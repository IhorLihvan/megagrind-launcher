# MEGA GRID Launcher

Лаунчер на Rust (eframe/egui) для збірки MEGA GRID: Minecraft 1.21.1 + NeoForge.
Один exe без інсталера, свої Java/ваніль/NeoForge, моди з маніфесту на GitHub (Modrinth, CurseForge, GitHub Release).
Повне ТЗ: [docs/TZ.md](docs/TZ.md).

## Склад

| Крейт | Призначення |
| --- | --- |
| `crates/core` | уся логіка без UI: завантажувач, Mojang, Java, NeoForge, синхронізація, запуск, самооновлення |
| `crates/gui` | вікно egui (`megagrid-launcher`) |
| `crates/cli` | тимчасовий CLI для перевірки core без UI |

## Збірка та тести

```
cargo test --workspace
cargo build --release -p megagrid-launcher
```

## CLI

```
megagrid-cli play --nick Test [--profile id] [--sync-only] [--skip-update] [--force] [--reset-configs]
megagrid-cli custom-mods
```

Змінні середовища для розробки: `MEGAGRID_DATA` (папка даних), `MEGAGRID_VERSION_URL` (адреса `version.json`).

## Налаштування репозиторіїв

У `crates/core/src/config.rs`:

- `DEFAULT_VERSION_URL` — `version.json` збірки (гілка `data`, розкладка як у KortelisyMine: `data/files/version.json`);
- `LAUNCHER_REPO` — репозиторій релізів лаунчера.

## Релізи лаунчера

Тег `launcher-vX.Y.Z` (версія має збігатися з `Cargo.toml`) запускає GitHub Actions: збирає Windows і Linux, рахує `.sha512` і вантажить у реліз.
Релізи збірки (`pack-*`) окремо; самооновлення їх ігнорує.

## Формат маніфесту

Див. розділ «Формат маніфесту» в ТЗ. Клієнт також читає старий формат KortelisyMine (`version`, `url`, `type: modification|temp`), але секція `game` у `manifest.json` обов'язкова.
