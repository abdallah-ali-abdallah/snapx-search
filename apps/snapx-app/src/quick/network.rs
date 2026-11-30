//! Typed, read-only network observations. The Linux resource provider remains in resource.rs.
use serde::{Deserialize, Serialize};

#[cfg(any(target_os = "macos", test))]
mod collector;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::shutdown;
#[cfg(target_os = "macos")]
pub use macos::{sample, Monitor};

pub fn unavailable(error: &str) -> Vec<super::launcher::Row> {
    super::resource::info("Network usage unavailable", error)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Rates {
    pub download: Option<f64>,
    pub upload: Option<f64>,
}

impl Rates {
    pub fn display(value: Option<f64>) -> String {
        value
            .filter(|n| n.is_finite() && *n >= 0.0)
            .map(|n| format!("{}/s", super::kill::format_ram(n as u64)))
            .unwrap_or_else(|| "Unavailable".into())
    }
    #[cfg(any(target_os = "macos", test))]
    fn activity(&self) -> f64 {
        self.download.unwrap_or(0.0) + self.upload.unwrap_or(0.0)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Connection {
    pub id: String,
    pub pid: u32,
    pub process: String,
    pub protocol: String,
    pub local: String,
    pub remote: String,
    pub interface: String,
    pub state: String,
    pub executable: Option<String>,
    pub rates: Rates,
}

impl Connection {
    pub fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        query.is_empty()
            || format!(
                "{} {} {} {} {} {} {} {} {}",
                self.pid,
                self.process,
                self.protocol,
                self.local,
                self.remote,
                self.interface,
                self.state,
                self.executable.as_deref().unwrap_or(""),
                self.id
            )
            .to_lowercase()
            .contains(&query)
    }
}

/// Attached only to network inspection rows; text formatting is never the data source.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppNetwork {
    pub key: String,
    pub sequence: u64,
    pub all_connections: bool,
    pub warming_up: bool,
    pub partial: bool,
    pub rates: Rates,
    pub connections: Vec<Connection>,
}
