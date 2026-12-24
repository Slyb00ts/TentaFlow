// ============ File: project_studio/service/mod.rs - service reports: faults the contractor repairs within the times of the contract ============
//
// A report lives in the project's own database. `clock` knows the deadlines,
// `steps` what each side may do, `marks` writes warnings and overruns, `watch`
// looks at the deadlines nobody clicks, `notices` tells the people and
// `confirmation` writes to whoever reported.

pub mod clock;
pub mod confirmation;
pub mod marks;
pub mod notices;
pub mod settings;
pub mod steps;
pub mod store;
#[cfg(test)]
mod tests;
pub mod watch;

use tentaflow_protocol::project_studio::access::{
    ProjectAccessWire, ProjectArea, ProjectFunctionWire, ProjectPermissionLevel,
};

pub use crate::processes::human_tasks::TaskRefusal as Refusal;

/// The project module, and the built-in function of the people who report
/// faults and decide how serious they are.
pub const MODULE: &str = "service";
pub const CUSTOMER: &str = "customer";

/// Which side of the contract a person is on. Nobody gets the customer's side
/// from being an administrator: it is given as a function of the project.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Side {
    pub customer: bool,
    pub contractor: bool,
    /// May look at the reports, also without being on either side.
    pub reads: bool,
}

impl Side {
    /// The contractor is whoever may change the tasks of the project, also when
    /// the project has its tasks switched off.
    pub fn of(access: &ProjectAccessWire, catalogue: &[ProjectFunctionWire]) -> Self {
        if !access.has_access {
            return Self::default();
        }
        let tasks = super::models::function_level(&access.functions, catalogue, ProjectArea::Tasks);
        let customer = access.functions.iter().any(|id| id == CUSTOMER);
        let contractor = access.project_admin || tasks >= ProjectPermissionLevel::Write;
        Self {
            customer,
            contractor,
            reads: customer
                || contractor
                || access.app_admin
                || tasks >= ProjectPermissionLevel::Read,
        }
    }

    pub fn any(self) -> bool {
        self.customer || self.contractor
    }
}

/// Whether the project has the module on and lets this person look at it.
pub fn is_open_to(access: &ProjectAccessWire, side: Side) -> bool {
    side.reads && access.enabled_modules.iter().any(|module| module == MODULE)
}
