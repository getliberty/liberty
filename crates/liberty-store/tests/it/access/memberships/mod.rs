//! Who holds a role in a project (`public.memberships`,
//! `public.robot_memberships`): the rows (`rows`), the access generation
//! every change of them moves (`generation`, migration 0114) and the one
//! lock order of their writers (`lock_order`, migration 0116; robot
//! rotation and deletion: `robot_locks`, migration 0119).

mod generation;
mod lock_order;
mod robot_locks;
mod rows;
