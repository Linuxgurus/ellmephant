use super::Session;
use crate::error::Result;
use crate::store::{self, config};

impl Session {
    pub fn config_get(&self, key: &str) -> Result<Option<config::Item>> {
        config::get(&self.conn, &self.reader, key)
    }

    pub fn config_list(&self, prefix: Option<&str>) -> Result<Vec<config::Item>> {
        config::list(&self.conn, &self.reader, prefix)
    }

    pub fn config_set(
        &self,
        who: &str,
        key: &str,
        value: &str,
        source: Option<&str>,
    ) -> Result<config::Item> {
        let reader = store::audience::Reader::pen(who)
            .in_tree(&self.conn)
            .with_borrowed(&self.conn);
        config::set(&self.conn, &reader, who, key, value, source)
    }

    pub fn config_unset(&self, who: &str, key: &str) -> Result<Option<config::Item>> {
        let reader = store::audience::Reader::pen(who)
            .in_tree(&self.conn)
            .with_borrowed(&self.conn);
        config::unset(&self.conn, &reader, who, key)
    }

    pub fn config_define(
        &self,
        who: &str,
        key: &str,
        value: &str,
        set_audience: &str,
        read_audience: &str,
        source: &str,
    ) -> Result<config::Item> {
        let reader = store::audience::Reader::pen(who)
            .in_tree(&self.conn)
            .with_borrowed(&self.conn);
        config::define(
            &self.conn,
            &reader,
            config::ConfigSpec {
                who: Some(who),
                key,
                value,
                set_audience,
                read_audience,
                source,
            },
        )
    }
}
