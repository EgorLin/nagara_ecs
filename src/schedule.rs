mod graph;
mod plan;
mod set;

pub use set::{Feature, SystemSet};

use core::any::{TypeId, type_name};
use core::fmt;
use std::collections::HashMap;

use crate::{ChangeTick, StepInput, System, SystemContext, Tick, World, WorldId};

use graph::{Edge, EdgeKind, EdgeNode};
use plan::RunPlan;

type Condition = Box<dyn FnMut(&World, Tick) -> bool + Send + Sync>;

/// Schedule-local system handle in registration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SystemId(u32);

/// Schedule-local set handle in registration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SetId(u16);

/// A schedule build or lookup failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleError {
    /// The schedule has already been initialized.
    AlreadyInitialized,
    /// The typed set was never registered.
    UnknownSet {
        /// Registered type name of the missing set.
        name: &'static str,
    },
    /// A system belongs to two sets ordered relative to each other.
    OverlappingSets {
        /// System belonging to both sets.
        system: SystemId,
        /// First ordered set.
        first: SetId,
        /// Second ordered set.
        second: SetId,
    },
    /// The set ordering graph contains a cycle.
    SetCycle {
        /// Names of the sets involved in the cycle.
        names: Vec<&'static str>,
    },
    /// The flattened system ordering graph contains a cycle.
    SystemCycle {
        /// Systems involved in the cycle.
        systems: Vec<SystemId>,
    },
}

impl fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScheduleError::AlreadyInitialized => write!(f, "schedule is already initialized"),
            ScheduleError::UnknownSet { name } => write!(f, "unknown set `{name}`"),
            ScheduleError::OverlappingSets {
                system,
                first,
                second,
            } => write!(
                f,
                "system {system:?} is in overlapping ordered sets {first:?} and {second:?}"
            ),
            ScheduleError::SetCycle { names } => {
                write!(f, "set cycle: {}", names.join(" -> "))
            }
            ScheduleError::SystemCycle { systems } => {
                write!(f, "system cycle involving {systems:?}")
            }
        }
    }
}

impl std::error::Error for ScheduleError {}

/// Registered systems, sets, and edges that build into one execution plan.
pub struct Schedule {
    systems: Vec<SystemSlot>,
    sets: Vec<SetSlot>,
    set_index: HashMap<TypeId, SetId>,
    edges: Vec<Edge>,
    plan: Option<RunPlan>,
    bound: Option<(WorldId, u64)>,
    runnable: Vec<bool>,
    set_condition_cache: Vec<Option<bool>>,
    shut_down: bool,
}

struct SystemSlot {
    system: Box<dyn System>,
    // Retained for named diagnostics.
    #[allow(dead_code)]
    type_name: &'static str,
    enabled: bool,
    sets: Vec<SetId>,
    active: bool,
    last_change: ChangeTick,
    condition: Option<Condition>,
}

struct SetSlot {
    name: &'static str,
    enabled: bool,
    members: Vec<SystemId>,
    condition: Option<Condition>,
}

impl Default for Schedule {
    fn default() -> Self {
        Self::new()
    }
}

impl Schedule {
    /// Creates an empty schedule.
    pub fn new() -> Self {
        Schedule {
            systems: Vec::new(),
            sets: Vec::new(),
            set_index: HashMap::new(),
            edges: Vec::new(),
            plan: None,
            bound: None,
            runnable: Vec::new(),
            set_condition_cache: Vec::new(),
            shut_down: false,
        }
    }

    /// Registers a set type, returning the existing id on repeat use.
    ///
    /// # Panics
    ///
    /// Panics after a successful [`Schedule::initialize`].
    pub fn add_set<S: SystemSet>(&mut self) -> SetId {
        self.assert_registration_open();
        let type_id = TypeId::of::<S>();
        if let Some(&id) = self.set_index.get(&type_id) {
            return id;
        }
        let id = SetId(u16::try_from(self.sets.len()).expect("set count exceeds u16"));
        self.sets.push(SetSlot {
            name: type_name::<S>(),
            enabled: true,
            members: Vec::new(),
            condition: None,
        });
        self.set_condition_cache.push(None);
        self.set_index.insert(type_id, id);
        id
    }

    /// Registers a [`Feature`]'s sets, systems, and ordering rules into this schedule.
    ///
    /// # Panics
    ///
    /// Panics after a successful [`Schedule::initialize`].
    pub fn add_feature(&mut self, mut feature: impl Feature) -> &mut Self {
        feature.register(self);
        self
    }

    /// Registers a system and returns its configuration builder.
    ///
    /// # Panics
    ///
    /// Panics after a successful [`Schedule::initialize`].
    pub fn add_system<S: System>(&mut self, system: S) -> SystemConfig<'_> {
        self.assert_registration_open();
        let id = SystemId(u32::try_from(self.systems.len()).expect("system count exceeds u32"));
        self.systems.push(SystemSlot {
            system: Box::new(system),
            type_name: type_name::<S>(),
            enabled: true,
            sets: Vec::new(),
            active: false,
            last_change: ChangeTick::ZERO,
            condition: None,
        });
        self.runnable.push(false);
        SystemConfig { schedule: self, id }
    }

    /// Orders `earlier` before `later` by system id.
    ///
    /// # Panics
    ///
    /// Panics on an out-of-range id or after [`Schedule::initialize`].
    pub fn add_order(&mut self, earlier: SystemId, later: SystemId) {
        self.assert_registration_open();
        self.system_slot_index(earlier);
        self.system_slot_index(later);
        self.push_edge(EdgeNode::System(earlier), EdgeNode::System(later), EdgeKind::Order);
    }

    /// Adds a dependency edge from `prerequisite` to `dependent`.
    ///
    /// # Panics
    ///
    /// Panics on an out-of-range id or after [`Schedule::initialize`].
    pub fn add_dependency(&mut self, dependent: SystemId, prerequisite: SystemId) {
        self.assert_registration_open();
        self.system_slot_index(dependent);
        self.system_slot_index(prerequisite);
        self.push_edge(
            EdgeNode::System(prerequisite),
            EdgeNode::System(dependent),
            EdgeKind::Dependency,
        );
    }

    /// Orders all members of `Earlier` before all members of `Later`.
    ///
    /// # Panics
    ///
    /// Panics after [`Schedule::initialize`].
    pub fn set_after<Later: SystemSet, Earlier: SystemSet>(&mut self) {
        self.assert_registration_open();
        let later = self.add_set::<Later>();
        let earlier = self.add_set::<Earlier>();
        self.push_edge(
            EdgeNode::Set(earlier),
            EdgeNode::Set(later),
            EdgeKind::Order,
        );
    }

    /// Orders all members of `Earlier` before all members of `Later`.
    ///
    /// # Panics
    ///
    /// Panics after [`Schedule::initialize`].
    pub fn set_before<Earlier: SystemSet, Later: SystemSet>(&mut self) {
        self.assert_registration_open();
        let earlier = self.add_set::<Earlier>();
        let later = self.add_set::<Later>();
        self.push_edge(
            EdgeNode::Set(earlier),
            EdgeNode::Set(later),
            EdgeKind::Order,
        );
    }

    /// Makes every member of `Later` depend on every member of `Earlier`.
    ///
    /// # Panics
    ///
    /// Panics after [`Schedule::initialize`].
    pub fn set_depends_on<Later: SystemSet, Earlier: SystemSet>(&mut self) {
        self.assert_registration_open();
        let later = self.add_set::<Later>();
        let earlier = self.add_set::<Earlier>();
        self.push_edge(
            EdgeNode::Set(earlier),
            EdgeNode::Set(later),
            EdgeKind::Dependency,
        );
    }

    /// Builds the execution plan and runs every system's `init` hook.
    ///
    /// The plan is frozen after this call. A panic from a system's `init` is
    /// not rolled back; the schedule is left unusable.
    pub fn initialize(&mut self, world: &mut World) -> Result<(), ScheduleError> {
        if self.plan.is_some() {
            return Err(ScheduleError::AlreadyInitialized);
        }
        let plan = graph::build(&self.systems, &self.sets, &self.edges)?;
        let order = plan.order().to_vec();
        self.plan = Some(plan);
        let tail = world.visible_change_tick();
        for id in order {
            let index = self.system_slot_index(id);
            self.systems[index].system.init(world);
            self.systems[index].last_change = tail;
        }
        self.bound = Some((world.id(), world.instance_id()));
        Ok(())
    }

    /// Runs one step over the frozen plan without advancing the tick.
    ///
    /// # Panics
    ///
    /// Panics before [`Schedule::initialize`], after [`Schedule::shutdown`], or
    /// when `world` is not the world this schedule was initialized with.
    pub fn run(&mut self, world: &mut World, step: StepInput) {
        assert!(self.plan.is_some(), "schedule is not initialized");
        assert!(!self.shut_down, "schedule has been shut down");
        let (world_id, instance_id) = self.bound.expect("initialized schedule is bound");
        assert_eq!(world.id(), world_id, "schedule is bound to a different world");
        assert_eq!(
            world.instance_id(),
            instance_id,
            "schedule is bound to a different world instance"
        );

        let plan = self.plan.take().expect("schedule is not initialized");
        let tick = world.tick();

        for &id in plan.order() {
            let index = self.system_slot_index(id);
            let effective = self.effective_enabled(index);
            let active = self.systems[index].active;
            if effective && !active {
                let ctx = &mut SystemContext::new(world, step);
                self.systems[index].system.on_enable(ctx);
                self.systems[index].active = true;
            } else if !effective && active {
                let ctx = &mut SystemContext::new(world, step);
                self.systems[index].system.on_disable(ctx);
                self.systems[index].active = false;
            }
        }

        self.set_condition_cache.fill(None);
        for &id in plan.order() {
            let index = self.system_slot_index(id);
            if !self.effective_enabled(index) {
                self.runnable[index] = false;
                continue;
            }

            let mut pass = true;
            for position in 0..self.systems[index].sets.len() {
                let set_index = self.systems[index].sets[position].0 as usize;
                let value = match self.set_condition_cache[set_index] {
                    Some(value) => value,
                    None => {
                        let value = match self.sets[set_index].condition.as_mut() {
                            Some(condition) => condition(world, tick),
                            None => true,
                        };
                        self.set_condition_cache[set_index] = Some(value);
                        value
                    }
                };
                if !value {
                    pass = false;
                    break;
                }
            }

            if pass {
                pass = match self.systems[index].condition.as_mut() {
                    Some(condition) => condition(world, tick),
                    None => true,
                };
            }
            self.runnable[index] = pass;
        }

        for &id in plan.order() {
            let index = self.system_slot_index(id);
            if !self.runnable[index] {
                continue;
            }
            let last_change = self.systems[index].last_change;
            let visible_change = world.visible_change_tick();
            let mut ctx = SystemContext::new_scoped(world, step, last_change, visible_change);
            self.systems[index].system.update(&mut ctx);
            self.systems[index].last_change = ctx.visible_change_tick();
        }

        self.plan = Some(plan);
    }

    /// Disposes every system in reverse plan order.
    ///
    /// Does nothing before [`Schedule::initialize`] or after a previous
    /// [`Schedule::shutdown`].
    ///
    /// # Panics
    ///
    /// Panics when `world` is not the world this schedule was initialized with.
    pub fn shutdown(&mut self, world: &mut World) {
        if self.plan.is_none() || self.shut_down {
            return;
        }
        let (world_id, instance_id) = self.bound.expect("initialized schedule is bound");
        assert_eq!(world.id(), world_id, "schedule is bound to a different world");
        assert_eq!(
            world.instance_id(),
            instance_id,
            "schedule is bound to a different world instance"
        );

        let plan = self.plan.take().expect("schedule is not initialized");
        for &id in plan.order().iter().rev() {
            let index = self.system_slot_index(id);
            self.systems[index].system.dispose(world);
        }
        self.plan = Some(plan);
        self.shut_down = true;
    }

    /// Sets a run condition on a typed set, replacing any previous one.
    ///
    /// Registers the set on first use.
    ///
    /// # Panics
    ///
    /// Panics after [`Schedule::initialize`].
    pub fn set_run_if<S: SystemSet>(
        &mut self,
        condition: impl FnMut(&World, Tick) -> bool + Send + Sync + 'static,
    ) {
        self.assert_registration_open();
        let set = self.add_set::<S>();
        let index = self.set_slot_index(set);
        self.sets[index].condition = Some(Box::new(condition));
    }

    /// Returns the frozen execution order.
    ///
    /// # Panics
    ///
    /// Panics before a successful [`Schedule::initialize`].
    pub fn execution_order(&self) -> &[SystemId] {
        self.plan
            .as_ref()
            .expect("schedule is not initialized")
            .order()
    }

    /// Enables a registered set type.
    ///
    /// Returns [`ScheduleError::UnknownSet`] when the type was never registered.
    pub fn enable<S: SystemSet>(&mut self) -> Result<(), ScheduleError> {
        let set = self.typed_set::<S>()?;
        let index = self.set_slot_index(set);
        self.sets[index].enabled = true;
        Ok(())
    }

    /// Disables a registered set type.
    ///
    /// Returns [`ScheduleError::UnknownSet`] when the type was never registered.
    pub fn disable<S: SystemSet>(&mut self) -> Result<(), ScheduleError> {
        let set = self.typed_set::<S>()?;
        let index = self.set_slot_index(set);
        self.sets[index].enabled = false;
        Ok(())
    }

    /// Enables a set by id.
    ///
    /// # Panics
    ///
    /// Panics on an out-of-range id.
    pub fn enable_set(&mut self, set: SetId) {
        let index = self.set_slot_index(set);
        self.sets[index].enabled = true;
    }

    /// Disables a set by id.
    ///
    /// # Panics
    ///
    /// Panics on an out-of-range id.
    pub fn disable_set(&mut self, set: SetId) {
        let index = self.set_slot_index(set);
        self.sets[index].enabled = false;
    }

    /// Enables a system by id.
    ///
    /// # Panics
    ///
    /// Panics on an out-of-range id.
    pub fn enable_system(&mut self, system: SystemId) {
        let index = self.system_slot_index(system);
        self.systems[index].enabled = true;
    }

    /// Disables a system by id.
    ///
    /// # Panics
    ///
    /// Panics on an out-of-range id.
    pub fn disable_system(&mut self, system: SystemId) {
        let index = self.system_slot_index(system);
        self.systems[index].enabled = false;
    }

    fn effective_enabled(&self, index: usize) -> bool {
        self.systems[index].enabled
            && self.systems[index]
                .sets
                .iter()
                .all(|set| self.sets[set.0 as usize].enabled)
    }

    fn typed_set<S: SystemSet>(&self) -> Result<SetId, ScheduleError> {
        self.set_index
            .get(&TypeId::of::<S>())
            .copied()
            .ok_or(ScheduleError::UnknownSet {
                name: type_name::<S>(),
            })
    }

    fn assert_registration_open(&self) {
        assert!(
            self.plan.is_none(),
            "schedule registration is closed after initialize"
        );
    }

    fn push_edge(&mut self, from: EdgeNode, to: EdgeNode, kind: EdgeKind) {
        self.edges.push(Edge { from, to, kind });
    }

    fn add_member(&mut self, system: SystemId, set: SetId) {
        let system_index = self.system_slot_index(system);
        let set_index = self.set_slot_index(set);
        if !self.systems[system_index].sets.contains(&set) {
            self.systems[system_index].sets.push(set);
            self.sets[set_index].members.push(system);
        }
    }

    fn system_slot_index(&self, id: SystemId) -> usize {
        let index = id.0 as usize;
        assert!(index < self.systems.len(), "system id {id:?} is out of range");
        index
    }

    fn set_slot_index(&self, id: SetId) -> usize {
        let index = id.0 as usize;
        assert!(index < self.sets.len(), "set id {id:?} is out of range");
        index
    }
}

/// Builder for registering edges and membership on one system.
pub struct SystemConfig<'a> {
    schedule: &'a mut Schedule,
    id: SystemId,
}

impl SystemConfig<'_> {
    /// Returns the id assigned to this system.
    pub fn id(&self) -> SystemId {
        self.id
    }

    /// Adds this system to a set, registering the set on first use.
    ///
    /// # Panics
    ///
    /// Panics after [`Schedule::initialize`].
    pub fn in_set<S: SystemSet>(self) -> Self {
        self.schedule.assert_registration_open();
        let set = self.schedule.add_set::<S>();
        self.schedule.add_member(self.id, set);
        self
    }

    /// Orders this system after `system`.
    ///
    /// # Panics
    ///
    /// Panics on an out-of-range id or after [`Schedule::initialize`].
    pub fn after(self, system: SystemId) -> Self {
        self.schedule.add_order(system, self.id);
        self
    }

    /// Orders this system before `system`.
    ///
    /// # Panics
    ///
    /// Panics on an out-of-range id or after [`Schedule::initialize`].
    pub fn before(self, system: SystemId) -> Self {
        self.schedule.add_order(self.id, system);
        self
    }

    /// Orders this system after every member of a set.
    ///
    /// # Panics
    ///
    /// Panics after [`Schedule::initialize`].
    pub fn after_set<S: SystemSet>(self) -> Self {
        self.schedule.assert_registration_open();
        let set = self.schedule.add_set::<S>();
        self.schedule.push_edge(
            EdgeNode::Set(set),
            EdgeNode::System(self.id),
            EdgeKind::Order,
        );
        self
    }

    /// Orders this system before every member of a set.
    ///
    /// # Panics
    ///
    /// Panics after [`Schedule::initialize`].
    pub fn before_set<S: SystemSet>(self) -> Self {
        self.schedule.assert_registration_open();
        let set = self.schedule.add_set::<S>();
        self.schedule.push_edge(
            EdgeNode::System(self.id),
            EdgeNode::Set(set),
            EdgeKind::Order,
        );
        self
    }

    /// Makes this system depend on `system`.
    ///
    /// # Panics
    ///
    /// Panics on an out-of-range id or after [`Schedule::initialize`].
    pub fn depends_on(self, system: SystemId) -> Self {
        self.schedule.add_dependency(self.id, system);
        self
    }

    /// Makes this system depend on every member of a set.
    ///
    /// # Panics
    ///
    /// Panics after [`Schedule::initialize`].
    pub fn depends_on_set<S: SystemSet>(self) -> Self {
        self.schedule.assert_registration_open();
        let set = self.schedule.add_set::<S>();
        self.schedule.push_edge(
            EdgeNode::Set(set),
            EdgeNode::System(self.id),
            EdgeKind::Dependency,
        );
        self
    }

    /// Sets the system's own enable bit.
    ///
    /// # Panics
    ///
    /// Panics after [`Schedule::initialize`].
    pub fn enabled(self, enabled: bool) -> Self {
        self.schedule.assert_registration_open();
        let index = self.schedule.system_slot_index(self.id);
        self.schedule.systems[index].enabled = enabled;
        self
    }

    /// Sets a run condition on this system, replacing any previous one.
    ///
    /// Combine multiple predicates inside one closure.
    pub fn run_if<F>(self, condition: F) -> Self
    where
        F: FnMut(&World, Tick) -> bool + Send + Sync + 'static,
    {
        let index = self.schedule.system_slot_index(self.id);
        self.schedule.systems[index].condition = Some(Box::new(condition));
        self
    }

    /// Runs this system only when at least one entity matches `F`.
    pub fn run_if_exists<F: crate::QueryFilter + 'static>(self) -> Self {
        let mut q = crate::Query::<F>::new();
        self.run_if(move |world, _tick| q.exists(world))
    }

    /// Runs this system only when no live entity matches `F`.
    pub fn run_if_not<F: crate::QueryFilter + 'static>(self) -> Self {
        let mut q = crate::Query::<F>::new();
        self.run_if(move |world, _tick| !q.exists(world))
    }
}

