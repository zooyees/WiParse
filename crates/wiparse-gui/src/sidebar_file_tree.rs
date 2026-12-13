//! Shared on-demand directory browser. Each panel has its own root and selection.
mod browser;
pub(crate) mod view;
pub(crate) use browser::Browser;
