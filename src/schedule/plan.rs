use super::graph::SystemEdge;
use super::SystemId;

pub(crate) struct RunPlan {
    order: Vec<SystemId>,
    dependencies: Vec<Vec<SystemId>>,
    dependents: Vec<Vec<SystemId>>,
    edges: Vec<SystemEdge>,
}

impl RunPlan {
    pub(crate) fn new(
        order: Vec<SystemId>,
        dependencies: Vec<Vec<SystemId>>,
        dependents: Vec<Vec<SystemId>>,
        edges: Vec<SystemEdge>,
   ) -> Self {
        RunPlan {
            order,
            dependencies,
            dependents,
            edges,
        }
    }

    pub(crate) fn order(&self) -> &[SystemId] {
        &self.order
    }

    #[allow(dead_code)]
    pub(crate) fn dependencies(&self) -> &[Vec<SystemId>] {
        &self.dependencies
    }

    #[allow(dead_code)]
    pub(crate) fn dependents(&self) -> &[Vec<SystemId>] {
        &self.dependents
    }

    #[allow(dead_code)]
    pub(crate) fn edges(&self) -> &[SystemEdge] {
        &self.edges
    }
}
