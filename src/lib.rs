pub mod catalog_transport;
pub mod coordinator;
pub mod icons;
pub mod lifecycle;
pub mod model;
pub mod pairing;
pub mod phone;
pub mod picker;
pub mod process_group;
pub mod settings;
pub mod startup;
pub mod storage;
pub mod stream;
#[cfg(test)]
#[path = "../tests/support/scratch.rs"]
mod test_scratch;
pub mod update;
