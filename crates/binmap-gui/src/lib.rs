//! The interface.
//!
//! This crate depends on `binmap-core` and `binmap-session` and on nothing
//! that computes. It reaches analyses through
//! [`binmap_core::facade::Engine`] and it cannot reach them any other way,
//! because it does not depend on a crate that has one (§2.4). Dropping the IPC
//! boundary removed the thing that used to prevent a view from calling an
//! analysis; the dependency graph is what prevents it now, and that is only
//! true for as long as this manifest stays short.
//!
//! [`state`] and [`control`] know nothing about windows, on purpose: what a
//! page would show and what a press would do are plain data, and a test can
//! drive all of it against a scripted engine.

pub mod app;
pub mod control;
pub mod dispatch;
pub mod state;
pub mod testing;
pub mod theme;
pub mod views;
pub mod widgets;
