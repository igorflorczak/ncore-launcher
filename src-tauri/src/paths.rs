use std::path::PathBuf;

pub fn root() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("NCore")
}
pub fn libraries() -> PathBuf { root().join("libraries") }
pub fn assets() -> PathBuf { root().join("assets") }
pub fn versions() -> PathBuf { root().join("versions") }
pub fn instances() -> PathBuf { root().join("instances") }
pub fn runtimes() -> PathBuf { root().join("runtimes") }
pub fn natives(instance_id: &str) -> PathBuf { root().join("natives").join(instance_id) }
