//! Ядро лаунчера MEGA GRID: без UI, уся робота — через канали подій.

pub mod auth;
pub mod manifest;
pub mod paths;

// Наступні етапи (див. docs/TZ.md): mojang, java, neoforge, sync, download,
// launch, selfupdate, settings.
