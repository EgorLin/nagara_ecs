use core::cmp::Reverse;
use std::collections::BinaryHeap;

use super::plan::RunPlan;
use super::{ScheduleError, SetId, SetSlot, SystemId, SystemSlot};

/// Strength of an ordering edge; a dependency also reserves a barrier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum EdgeKind {
    Order,
    Dependency,
}

/// Endpoint of a recorded edge.
#[derive(Debug, Clone, Copy)]
pub(crate) enum EdgeNode {
    System(SystemId),
    Set(SetId),
}

/// One edge in registration order.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Edge {
    pub(crate) from: EdgeNode,
    pub(crate) to: EdgeNode,
    pub(crate) kind: EdgeKind,
}

/// Flattened edge between two systems.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SystemEdge {
    pub(crate) from: SystemId,
    pub(crate) to: SystemId,
    pub(crate) kind: EdgeKind,
}

pub(crate) fn build(
    systems: &[SystemSlot],
    sets: &[SetSlot],
    edges: &[Edge],
) -> Result<RunPlan, ScheduleError> {
    let set_edges = collect_set_edges(edges);
    let set_order = set_kahn(sets.len(), &set_edges);
    if set_order.len() != sets.len() {
        let names = find_set_cycle(&set_order, sets.len(), &set_edges)
            .into_iter()
            .map(|id| sets[id.0 as usize].name)
            .collect();
        return Err(ScheduleError::SetCycle { names });
    }

    let reach = set_reachability(sets.len(), &set_edges);
    reject_overlaps(systems, &reach)?;

    let system_edges = expand_system_edges(sets, edges);
    let (order, emitted) = system_kahn(systems.len(), &system_edges);
    if order.len() != systems.len() {
        let systems = find_system_cycle(&emitted, systems.len(), &system_edges);
        return Err(ScheduleError::SystemCycle { systems });
    }

    let (dependencies, dependents) = adjacency(systems.len(), &system_edges);
    Ok(RunPlan::new(order, dependencies, dependents, system_edges))
}

fn collect_set_edges(edges: &[Edge]) -> Vec<(SetId, SetId)> {
    let mut pairs: Vec<(SetId, SetId)> = edges
        .iter()
        .filter_map(|edge| match (edge.from, edge.to) {
            (EdgeNode::Set(from), EdgeNode::Set(to)) => Some((from, to)),
            _ => None,
        })
        .collect();
    pairs.sort_unstable();
    pairs.dedup();
    pairs
}

fn set_kahn(set_count: usize, edges: &[(SetId, SetId)]) -> Vec<SetId> {
    let mut indegree = vec![0usize; set_count];
    let mut successors = vec![Vec::new(); set_count];
    for &(from, to) in edges {
        successors[from.0 as usize].push(to);
        indegree[to.0 as usize] += 1;
    }

    let mut ready = BinaryHeap::new();
    for (index, &degree) in indegree.iter().enumerate() {
        if degree == 0 {
            ready.push(Reverse(SetId(index as u16)));
        }
    }

    let mut order = Vec::with_capacity(set_count);
    while let Some(Reverse(id)) = ready.pop() {
        order.push(id);
        for &next in &successors[id.0 as usize] {
            let degree = &mut indegree[next.0 as usize];
            *degree -= 1;
            if *degree == 0 {
                ready.push(Reverse(next));
            }
        }
    }
    order
}

fn set_reachability(set_count: usize, edges: &[(SetId, SetId)]) -> Vec<Vec<bool>> {
    let mut reach = vec![vec![false; set_count]; set_count];
    for &(from, to) in edges {
        reach[from.0 as usize][to.0 as usize] = true;
    }
    for via in 0..set_count {
        for from in 0..set_count {
            if !reach[from][via] {
                continue;
            }
            #[allow(clippy::needless_range_loop)]
            for to in 0..set_count {
                if reach[via][to] {
                    reach[from][to] = true;
                }
            }
        }
    }
    reach
}

fn reject_overlaps(systems: &[SystemSlot], reach: &[Vec<bool>]) -> Result<(), ScheduleError> {
    for (system_index, slot) in systems.iter().enumerate() {
        for first_index in 0..slot.sets.len() {
            for second_index in (first_index + 1)..slot.sets.len() {
                let first = slot.sets[first_index];
                let second = slot.sets[second_index];
                let forward = reach[first.0 as usize][second.0 as usize];
                let backward = reach[second.0 as usize][first.0 as usize];
                if forward {
                    return Err(ScheduleError::OverlappingSets {
                        system: SystemId(system_index as u32),
                        first,
                        second,
                    });
                }
                if backward {
                    return Err(ScheduleError::OverlappingSets {
                        system: SystemId(system_index as u32),
                        first: second,
                        second: first,
                    });
                }
            }
        }
    }
    Ok(())
}

fn expand_system_edges(sets: &[SetSlot], edges: &[Edge]) -> Vec<SystemEdge> {
    let mut expanded = Vec::new();
    for edge in edges {
        match (edge.from, edge.to) {
            (EdgeNode::System(from), EdgeNode::System(to)) => {
                expanded.push(SystemEdge {
                    from,
                    to,
                    kind: edge.kind,
                });
            }
            (EdgeNode::System(from), EdgeNode::Set(to)) => {
                for &member in &sets[to.0 as usize].members {
                    expanded.push(SystemEdge {
                        from,
                        to: member,
                        kind: edge.kind,
                    });
                }
            }
            (EdgeNode::Set(from), EdgeNode::System(to)) => {
                for &member in &sets[from.0 as usize].members {
                    expanded.push(SystemEdge {
                        from: member,
                        to,
                        kind: edge.kind,
                    });
                }
            }
            (EdgeNode::Set(from), EdgeNode::Set(to)) => {
                for &from_member in &sets[from.0 as usize].members {
                    for &to_member in &sets[to.0 as usize].members {
                        expanded.push(SystemEdge {
                            from: from_member,
                            to: to_member,
                            kind: edge.kind,
                        });
                    }
                }
            }
        }
    }

    expanded.sort_by_key(|edge| (edge.from, edge.to, edge.kind));
    let mut deduped: Vec<SystemEdge> = Vec::with_capacity(expanded.len());
    for edge in expanded {
        if let Some(previous) = deduped.last_mut() {
            if previous.from == edge.from && previous.to == edge.to {
                if edge.kind > previous.kind {
                    previous.kind = edge.kind;
                }
                continue;
            }
        }
        deduped.push(edge);
    }
    deduped
}

fn system_kahn(system_count: usize, edges: &[SystemEdge]) -> (Vec<SystemId>, Vec<bool>) {
    let mut indegree = vec![0usize; system_count];
    let mut successors = vec![Vec::new(); system_count];
    for edge in edges {
        successors[edge.from.0 as usize].push(edge.to);
        indegree[edge.to.0 as usize] += 1;
    }

    let mut ready = BinaryHeap::new();
    for (index, &degree) in indegree.iter().enumerate() {
        if degree == 0 {
            ready.push(Reverse(SystemId(index as u32)));
        }
    }

    let mut order = Vec::with_capacity(system_count);
    let mut emitted = vec![false; system_count];
    while let Some(Reverse(id)) = ready.pop() {
        order.push(id);
        emitted[id.0 as usize] = true;
        for &next in &successors[id.0 as usize] {
            let degree = &mut indegree[next.0 as usize];
            *degree -= 1;
            if *degree == 0 {
                ready.push(Reverse(next));
            }
        }
    }
    (order, emitted)
}

fn adjacency(
    system_count: usize,
    edges: &[SystemEdge],
) -> (Vec<Vec<SystemId>>, Vec<Vec<SystemId>>) {
    let mut dependencies = vec![Vec::new(); system_count];
    let mut dependents = vec![Vec::new(); system_count];
    for edge in edges {
        dependents[edge.from.0 as usize].push(edge.to);
        dependencies[edge.to.0 as usize].push(edge.from);
    }
    (dependencies, dependents)
}

fn find_set_cycle(order: &[SetId], set_count: usize, edges: &[(SetId, SetId)]) -> Vec<SetId> {
    let mut emitted = vec![false; set_count];
    for &id in order {
        emitted[id.0 as usize] = true;
    }
    let mut predecessors = vec![Vec::new(); set_count];
    for &(from, to) in edges {
        predecessors[to.0 as usize].push(from);
    }
    walk_cycle(set_count, &emitted, &predecessors, |id| id.0 as usize)
        .into_iter()
        .map(|index| SetId(index as u16))
        .collect()
}

fn find_system_cycle(emitted: &[bool], system_count: usize, edges: &[SystemEdge]) -> Vec<SystemId> {
    let mut predecessors = vec![Vec::new(); system_count];
    for edge in edges {
        predecessors[edge.to.0 as usize].push(edge.from);
    }
    walk_cycle(system_count, emitted, &predecessors, |id| id.0 as usize)
        .into_iter()
        .map(|index| SystemId(index as u32))
        .collect()
}

fn walk_cycle<T: Copy>(
    node_count: usize,
    emitted: &[bool],
    predecessors: &[Vec<T>],
    index_of: impl Fn(T) -> usize,
) -> Vec<usize> {
    let start = match (0..node_count).find(|&index| !emitted[index]) {
        Some(start) => start,
        None => return Vec::new(),
    };

    let mut path_index = vec![usize::MAX; node_count];
    let mut path = Vec::new();
    let mut current = start;
    loop {
        if path_index[current] != usize::MAX {
            return path[path_index[current]..].to_vec();
        }
        path_index[current] = path.len();
        path.push(current);
        let next = predecessors[current]
            .iter()
            .find(|&&candidate| !emitted[index_of(candidate)])
            .copied();
        match next {
            Some(candidate) => current = index_of(candidate),
            None => return path,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Edge, EdgeKind, EdgeNode};
    use crate::schedule::Schedule;
    use crate::{System, SystemContext, World};

    struct Noop;

    impl System for Noop {
        fn update(&mut self, _ctx: &mut SystemContext<'_>) {}
    }

    fn world() -> World {
        World::builder().build()
    }

    #[test]
    fn registration_edges_keep_insertion_order() {
        let mut schedule = Schedule::new();
        let a = schedule.add_system(Noop).id();
        let b = schedule.add_system(Noop).id();
        let c = schedule.add_system(Noop).id();

        schedule.add_order(b, a);
        schedule.add_dependency(c, b);
        schedule.add_order(a, c);

        assert_eq!(schedule.edges.len(), 3);
        assert!(matches!(
            schedule.edges[0],
            Edge {
                from: EdgeNode::System(from),
                to: EdgeNode::System(to),
                kind: EdgeKind::Order,
            } if from == b && to == a
        ));
        assert!(matches!(
            schedule.edges[1],
            Edge {
                from: EdgeNode::System(from),
                to: EdgeNode::System(to),
                kind: EdgeKind::Dependency,
            } if from == b && to == c
        ));
        assert!(matches!(
            schedule.edges[2],
            Edge {
                from: EdgeNode::System(from),
                to: EdgeNode::System(to),
                kind: EdgeKind::Order,
            } if from == a && to == c
        ));
    }

    #[test]
    fn depends_on_keeps_barrier_kind() {
        let mut schedule = Schedule::new();
        let a = schedule.add_system(Noop).id();
        let b = schedule.add_system(Noop).depends_on(a).id();

        schedule.initialize(&mut world()).unwrap();

        let plan = schedule.plan.as_ref().unwrap();
        let edge = plan
            .edges()
            .iter()
            .find(|edge| edge.from == a && edge.to == b)
            .expect("dependency edge is in the plan");
        assert_eq!(edge.kind, EdgeKind::Dependency);
    }
}
