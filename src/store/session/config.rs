use super::Session;
use crate::error::Result;
use crate::store::config;

impl Session {
    pub fn config_get(&self, key: &str) -> Result<Option<config::Item>> {
        config::get(&self.conn, key)
    }

    pub fn config_list(&self, prefix: Option<&str>) -> Result<Vec<config::Item>> {
        config::list(&self.conn, prefix)
    }

    pub fn config_set(&self, key: &str, value: &str, source: Option<&str>) -> Result<config::Item> {
        config::set(&self.conn, key, value, source)
    }

    pub fn config_unset(&self, key: &str) -> Result<Option<config::Item>> {
        config::unset(&self.conn, key)
    }

    pub fn config_define(&self, key: &str, value: &str, source: &str) -> Result<config::Item> {
        config::define(&self.conn, config::ConfigSpec { key, value, source })
    }
}
