# Full-Auto Exit Report

- **Repository:** `ndx-au/resource-cop` (`main`)
- **Started UTC:** 2026-12-04T02:47:58Z · **Finished UTC:** 2026-12-04T08:25:45Z
- **Start revision:** `71b9e6306d84599592524decbe6d152c8acb8124` · **End revision:** `2fed8f9b6120d197eb1ffe442dcd49673a5d64a7`
- **Overall outcome:** `PARTIAL_WITH_BLOCKERS`
- **Phases:** `6` clean · `2` partial · `0` blocked · `0` unplanned

## Phase outcome matrix

| Phase | Milestone | Status | Fix passes used | Slices closed / total | Retained fix ledger | Notes |
| --- | --- | --- | --- | --- | --- | --- |
| `P00` | `M0` | `PHASE_CLEAN` | 0 | 5 / 5 | *(deleted)* | Pre-existing clean baseline (`#2`–`#6`). |
| `P01` | `M0` | `PHASE_CLEAN` | 0 | 7 / 7 | *(deleted)* | Pre-existing clean baseline (`#7`–`#13`). |
| `P02` | `M1` | `PHASE_CLEAN` | 1 | 7 / 7 | *(deleted)* | Completed `P02-S05` (`#18`, `rcop tui` 3.70–3.74 MiB RSS), `P02-S06` (`#19`, `skills/resource-cop/SKILL.md` + `rcop skill install`), resolved `F01` (`chaos_harness` `--proc-root` ambient host isolation at `c1154b4`), and closed `P02-S07` (`#20`) at `642ff54`. |
| `P03` | `M1` | `PHASE_CLEAN` | 1 | 7 / 7 | *(deleted)* | Composed and delivered `P03-S01`–`P03-S07` (`#21`–`#27`): `rcop processes`, `/proc/*/fd` open-FD + symlink-escape/.git safety gate, `rcop disk scan`/`clean`, OS + Cargo + Docker drift audit, multi-agent stress harness, `Cargo.lock` sync (`9ea5a11`), closed at `1b4ae1c`. |
| `P04` | `M2` | `PARTIAL` | 0 | 5 / 6 | `phase-fix-P04.md` | Delivered and closed `P04-S01`–`P04-S05` (`#28`–`#32`): TMOG bridge, Polkit policy, `ksni` zero-GTK tray (`5568–5692 kB` RSS), 5-view `egui` UI, D-Bus/Xvfb CI smoke (`47268999382`). `P04-S06` (`#33`) held open solely for `B01` (live Ubuntu 26.04 GNOME Wayland + hardware-GL `< 30 MiB` UI RSS external qualification). |
| `P05` | `M2` | `PARTIAL` | 0 | 5 / 6 | `phase-fix-P05.md` | Delivered and closed `P05-S01`–`P05-S05` (`#34`–`#38`): Node/Python/Go/JVM/C++/Bazel/Nix/Podman/Ollama auditors, `rcop mcp` stdio server, `install-system`/`uninstall-system`, `.deb`/tarball pipeline + `ubuntu:24.04` container round-trip (`47277761420`). `P05-S06` (`#39`) held open solely for `B02` (live PID 1 systemd-booted Ubuntu 26.04 VM activation). |
| `P06` | `M3` | `PHASE_CLEAN` | 0 | 5 / 5 | *(deleted)* | Composed and delivered `P06-S01`–`P06-S05` (`#40`–`#44`): `crates/rcop-macos` (`PlatformBackend`, `vm_stat`, `taskpolicy`, `SIGSTOP`, `launchd`, Docker/OrbStack/Colima audits, open-FD sweeper), `tray-icon` Menu Bar, `macos-latest` CI job (`47286174211`, `47286984921`), closed at `bb4a820`. |
| `P07` | `M3` | `PHASE_CLEAN` | 0 | 5 / 5 | *(deleted)* | Composed and delivered `P07-S01`–`P07-S05` (`#45`–`#49`): `crates/rcop-windows` (`PlatformBackend`, `GlobalMemoryStatusEx`, Job Objects, `EcoQoS`, `NtSuspendProcess`, Named Pipe/AF_UNIX IPC, `.wslconfig` audit, exclusive-handle sweeper), `tray-icon` Notification Area, `windows-latest` CI job (`47295405802`, `47296781045`), closed at `2fed8f9`. |

## Unresolvable blockers & deferred items

- **B01** (`External qualification`)
  - **Scope:** `P04` · Slices/Issues: `P04-S06` (`#33`)
  - **Details:** `F01` in `phase-fix-P04.md`. Live **Ubuntu 26.04 GNOME Wayland** desktop session with `ubuntu-appindicators` enabled and hardware-accelerated GL is unavailable on this headless Debian 13 host and on `ubuntu-latest` CI (`Xvfb` + Mesa `llvmpipe` software GL maps `90336 kB` instead of hardware-GL `< 30 MiB`, and GNOME Shell top-bar click-through cannot be exercised).
  - **Work completed around it (initiative):** All `P04` implementation slices (`#28`–`#32`) passed automated D-Bus (`dbus-run-session`) and `Xvfb` CI verification (`47268999382`, Tray RSS `5692 kB < 6 MiB`, `Daemon Offline` -> `L0 Healthy`, `SIGKILL` daemon/lease isolation, TMOG missing/present, UI clean `0 MiB` exit). Proceeded aggressively to deliver `P05`, `P06`, and `P07`.
  - **Action required to unblock:** Boot an interactive Ubuntu 26.04 GNOME Wayland desktop session (`ubuntu-appindicators` enabled, hardware GL), run `resource-copd`, `resource-cop-tray` (verify `< 6 MiB` RSS and top-bar shield), click "Open Resource Cop UI" (verify all 5 views and hardware-GL `< 30 MiB` RSS), close the UI (verify `0 MiB` remaining), record evidence on `#33`, and run `$ndx-verify-phase P04` to close `#33` and delete `phase-fix-P04.md`.

- **B02** (`External qualification`)
  - **Scope:** `P05` · Slices/Issues: `P05-S06` (`#39`)
  - **Details:** `F01` in `phase-fix-P05.md`. `P05` Exit Gate 3 requires live PID 1 `systemd` activation (`systemctl enable --now resource-copd.service`, `VmLck > 0` from `mlockall`, `OOMScoreAdjust=-1000`, and active `/workstation-containers.slice`) on a fresh Ubuntu 26.04 VM. Unprivileged Docker (`ubuntu:24.04`) cannot boot PID 1 `systemd` on this host.
  - **Work completed around it (initiative):** Delivered all `P05` code, MCP, expanded toolchain, packaging (`.deb` + `.tar.gz` + `SHA256SUMS`), `--dry-run` zero-mutation control, and `ubuntu:24.04` container `dpkg` + `rcop install-system`/`uninstall-system` round-trip (`#34`–`#38`, `47277761420`). Proceeded aggressively to deliver `P06` (`rcop-macos`) and `P07` (`rcop-windows`).
  - **Action required to unblock:** On a systemd-booted Ubuntu 26.04 VM, install `resource-cop_0.1.0_amd64.deb`, run `sudo rcop install-system`, verify `systemctl status resource-copd.service`, `VmLck > 0`, `oom_score_adj == -1000`, and `/workstation-containers.slice`, then run `sudo rcop uninstall-system` and `sudo dpkg -r resource-cop`. Record evidence on `#39` and run `$ndx-verify-phase P05` to close `#39` and delete `phase-fix-P05.md`.

## Retained `phase-fix-Pxx.md` files

- `phase-fix-P04.md` (1 open external qualification finding `F01` on `#33`)
- `phase-fix-P05.md` (1 open external qualification finding `F01` on `#39`)

## Recommended resume order

1. On a systemd-booted **Ubuntu 26.04 VM**, execute the `B02` `.deb` + `sudo rcop install-system` + `sudo rcop uninstall-system` verification checklist, post evidence on `#39`, and run `$ndx-verify-phase P05` (Pass 2) to close `#39` and remove `phase-fix-P05.md`.
2. On a live **Ubuntu 26.04 GNOME Wayland** desktop session (`ubuntu-appindicators` + hardware GL), execute the `B01` tray + 5-view UI RSS checklist, post evidence on `#33`, and run `$ndx-verify-phase P04` (Pass 2) to close `#33` and remove `phase-fix-P04.md`.
3. Once both `#33` and `#39` are closed, all phases `P00`–`P07` (`M0`–`M3`) are 100% complete (`46 / 46` slices closed).
