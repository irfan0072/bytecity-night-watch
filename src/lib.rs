//! BYTE CITY Night Watch: real-time banking fraud rule engine (Rust port).

pub mod canonical;
pub mod rx;
pub mod time;
pub mod types;
pub mod validator;

pub mod compiler {
    pub mod keywords;
    pub mod parser;
    pub use parser::{compile_rule, compile_rule_strict, compile_ruleset, RawRule};
}

pub mod engine {
    pub mod evaluator;
    pub mod features;
    pub mod ledger;
    pub mod ruleset;
}

pub mod session {
    pub mod manager;
    pub mod snapshot;
    pub mod store;
}

pub mod app;
