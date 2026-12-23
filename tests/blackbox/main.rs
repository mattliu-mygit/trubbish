//! Trubbish's black-box tests, which run the real binary on a throwaway state folder and a fake disk
//! (common.rs). They build into one test binary, so cargo runs them on its threads together.

mod chat;
mod clean;
mod common;
mod fake_helper;
mod helper;
mod history;
mod items;
mod manifest;
mod memory;
mod scans;
mod settings;
