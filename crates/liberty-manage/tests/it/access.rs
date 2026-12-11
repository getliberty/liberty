//! Project access through the service pipeline over a real store:
//! access requests (`access_requests`), invitations (`invites`) and direct
//! memberships (`members`), organization roles (`org_members`), and the
//! caller's own standing (`me`).

mod access_requests;
mod invites;
mod me;
mod members;
mod org_members;
