#![cfg(unix)]
//! Integration tests against an in-process SSH server on 127.0.0.1.

mod agent;
mod auth;
mod e2e;
mod exec;
mod forward;
mod host_keys;
mod jump;
mod latency;
mod mosh;
mod mosh_e2e;
mod pool;
mod shell;
mod support;
mod watchdog;

mod proxy;
mod proxy_command;
