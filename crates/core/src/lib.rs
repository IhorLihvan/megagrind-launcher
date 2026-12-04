//! Ядро лаунчера MEGA GRID: без UI, уся робота — через канали подій.

pub mod auth;
pub mod config;
pub mod ctx;
pub mod download;
pub mod events;
pub mod hashing;
pub mod java;
pub mod launch;
pub mod logging;
pub mod manifest;
pub mod manual;
pub mod mojang;
pub mod neoforge;
pub mod pack;
pub mod paths;
pub mod play;
pub mod selfupdate;
pub mod settings;
pub mod sync;

// Наступні етапи (див. docs/TZ.md): mojang, java, neoforge, sync, download,
// launch, selfupdate, settings.
