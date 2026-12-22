# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.11.0](https://github.com/instantOS/instantWM/compare/v0.10.0...v0.11.0) - 2026-12-22

### Added

- honor client-side decorations and Xwayland reservations
- advertise tiled_* states for tiled windows
- persist instantwmctl edits in config.toml
- bind tablet pad buttons to keybind actions
- mirror and honor _NET_WM_DESKTOP for XWayland windows

### Changed

- split randr into focused submodules
- split DrawContext image and color concerns

### Fixed

- prevent portal backend name replacement
- preserve panel settings across docked lid reopen
- bump xwayland thing
- don't advertise maximized/fullscreen without a size
- kill the test Xwayland via its pidfd, not SO_PEERCRED
- forward compositor-side key repeat to focused targets

### Other

- fix ci deps
- Merge branch 'dev'
- update stuff
- Merge branch 'dev' of https://github.com/instantOS/instantWM into dev
- fix systray outside click thingy
- Merge branch 'dev' of github.com:instantOS/instantWM into dev
- drain peer teardown before cleanup assertions
- rebase smithay fork onto cursor buffer security fix

## [0.10.0](https://github.com/instantOS/instantWM/compare/v0.9.0...v0.10.0) - 2026-12-04

### Added

- indicate draw-window zone with a crosshair cursor
- make fake fullscreen an armed per-window policy
- add window properties chooser
- open window properties from bar titles
- report startup and reload errors in status
- assign scratchpad roles from window rules

### Changed

- clarify placement terminology
- rename interaction drag state to pointer
- distinguish bar cells from visible tags
- drop unused return values
- return only geometry from floating promotion
- centralize instantMENU sessions
- migrate the layout chooser to the shared manager
- share instantMENU command and row handling
- batch grabs and lifecycle layout
- keep border buffers stable across frames
- drop unused tree insertion wrapper
- cache tray icon XRender pictures across repaints
- remove vestigial RuleFloat::Scratchpad
- make binding scopes explicit

### Fixed

- keep the active layout across config reload
- use FFI-safe point type for XFillPolygon
- build installable packages on supported releases
- reserve insertion solves for feasible splits
- preserve restore geometry and pointer coordinates
- match mirror modes against rotated outputs
- refresh persisted client placement on topology changes
- resolve surface ownership by root traversal
- adapt portal menu line height to list length
- share one font system across bar rasterizers
- preserve fullscreen geometry and menu state
- preserve grab and stacking behavior with caching
- keep border and close outline identities distinct
- defer seat focus clear out of resource destructors
- bind shifted desktop volume keys

### Other

- Merge branch 'main' into dev
- Merge branch 'dev' of ufr:~/stuff/instantWM into dev
- remove stale C/C++ editor configuration
- detect server-side client disconnects
- prettier shortcut portal menu
- bump stuff
- fmt
- add ability to disable default desktop binds
- Merge branch 'dev' of https://github.com/instantOS/instantWM into dev
- pin wayland-backend to dead-client fix
- describe the Super modifier and TOML configuration
- update stuff

## [0.9.0](https://github.com/instantOS/instantWM/compare/v0.8.2...v0.9.0) - 2026-11-26

### Added

- configure placement preview animations
- audit placement hitboxes and add Wayland overlay
- reflow tiled windows dropped on their own edges

### Changed

- clarify client geometry application
- bound automatic tree insertion search
- return Result from keybind merging
- rename legacy WM globals to state
- rename Client.name to Client.title
- remove always-Some Option wrappers

### Fixed

- route modal dialog input correctly
- resolve monitor positions after their anchors
- honor floating placement and decoration requests
- preserve and reuse keyboard placement targets
- detect an already running window manager
- send size with pending maximize configure
- restore persisted client tags across restarts
- handle RandR rotation in output geometry
- fail on invalid keybinds instead of skipping
- keep self-window placement local to the parent split
- suppress redundant synthetic pointer motion

### Other

- add flake support
- publish instantwm packages to the AUR
- generate Arch metadata as builder outside checkout
- bump stuff
- update per review, add nixos module
- CodeRabbit suggestions
- fix split hitbox oddity
- clippy
- Merge branch 'dev' of ufr:~/stuff/instantWM into dev
- Merge branch 'dev' of https://github.com/instantOS/instantWM into dev
- Merge pull request #295 from Pebor/main

## [0.8.2](https://github.com/instantOS/instantWM/compare/v0.8.1...v0.8.2) - 2026-11-23

### Changed

- use rustix for syscall wrappers
- share pointer motion policy across backends
- own DRM session and output runtime state

### Fixed

- floating resize offer
- preserve pointer behavior and IPC readiness ownership
- honor foreign toplevel activation

### Other

- Merge branch 'dev' of https://github.com/instantOS/instantWM into dev
- remove unused deps
- shift + left click to move window on workspace indicator
- fix single client floating drag
- refactor shortcuts portal
- remove old md plans
- Fix Wayland work areas and cursor animation at fractional scales
- Merge incoming dev changes
- bump stuff

## [0.8.1](https://github.com/instantOS/instantWM/compare/v0.8.0...v0.8.1) - 2026-11-14

### Fixed

- more compatible scratchpad name

### Other

- bump deps
- fix X11 animation refresh rate changes
- Merge branch 'main' of https://github.com/instantOS/instantWM into dev
- Fix Wayland animation cleanup after constrained resize replies
- Fix Wayland runtime scaling and logical coordinate handling
- Fix panel recovery after undocking and preserve closed-lid suppression
- fix desktop portal shortcuts thingy
- new alt-tab menu
- Merge branch 'dev' of https://github.com/instantOS/instantWM into dev

## [0.8.0](https://github.com/instantOS/instantWM/compare/v0.7.1...v0.8.0) - 2026-11-10

### Added

- add hostile-client fuzzing infrastructure
- update Smithay and adopt current APIs
- activate Xwayland on demand and recover after exit

### Changed

- fold the keyboard source into handle_keyboard

### Fixed

- stale test
- better looking shortcuts portal
- keep global shortcut dispatch off the shared registry
- tolerate Wayland event bursts from slow clients
- ignore queued maps for destroyed Wayland backend windows
- report damage for captured frames

### Other

- Merge branch 'main' of https://github.com/instantOS/instantWM
- Add bulk move and swap modifiers to tag dragging
- Fix scratchpad urgency visibility, XWayland input, and minimum sizing
- Merge branch 'main' of ufr:~/stuff/instantWM into dev
- Merge branch 'main' into dev
- Merge branch 'dev' of https://github.com/instantOS/instantWM into dev
- Add GlobalShortcuts portal support for Wayland and X11
- fix unplugging monitors causing window pile ups
- cargo update
- cover slow-client overflow and malformed frames
- bump stuff
- Expand raw Wayland protocol fuzzing with verified request sequences
- move IPC stuff to shared crate
- fix x modal focus bug

## [0.7.1](https://github.com/instantOS/instantWM/compare/v0.7.0...v0.7.1) - 2026-10-27

### Changed

- remove redundant work from input and rendering paths

### Fixed

- fix builds on postmarket os
- fix startup on multi gpu hybrid tablet thingy
- switching away from and to games
- enforce pointer constraints at focus dispatch boundaries
- monitor rotation on tablets
- touch on rotated screens
- touch screen bounds

### Other

- Merge branch 'dev' of https://github.com/instantOS/instantWM
- Fix X11 bar and tray visibility on stacked monitors
- Use shared terminal launcher for default actions

## [0.7.0](https://github.com/instantOS/instantWM/compare/v0.6.0...v0.7.0) - 2026-10-24

### Added

- bump Smithay and implement virtual keyboard support
- support zwlr_virtual_pointer_v1
- forward host gestures from the winit backend
- init layout menu
- anchor layout chooser with per-layout reset actions
- build Alpine apk packages for x86_64 and ARM64

### Changed

- unify backend policies and shared domain types
- remove dead code
- remove forwarding functions
- unify bar invalidation and backend reconciliation
- move head geometry onto OutputHeadConfiguration
- reduce compositor stalls and own helper lifecycles
- move tree thingy to method
- handle layout menu selections through output readiness

### Fixed

- simplify window closing
- keep XWayland modal dialogs managed
- order X11 bar painting and avoid redundant reconciliation
- make idle inhibitors reach the idle notifier
- separate XWayland stacking from input focus
- use current IPC geometry fields in integration tests

### Other

- update
- Merge branch 'main' of ufr:~/stuff/instantWM into dev
- Merge branch 'dev' of ufr:~/stuff/instantWM into dev
- Merge branch 'dev' of https://github.com/instantOS/instantWM into dev
- Merge branch 'dev' of ufr3:~/stuff/instantWM into dev
- bump deps
- clean up layout menu
- bump stuff

## [0.6.0](https://github.com/instantOS/instantWM/compare/v0.5.2...v0.6.0) - 2026-10-14

### Added

- add ins display binding and IPC helper

### Changed

- more explicit lid policy
- separate requested output state from lid suppression

### Fixed

- avoid waiting for flips on unchanged DRM devices
- enable hardware theme cursors and prioritize DRM rendering
- abort DRM frames when render fence waits fail

### Other

- Merge branch 'main' of https://github.com/instantOS/instantWM
- Fix Wayland layer stacking and focus above fullscreen windows
- Keep Wayland bar cache ready across fullscreen transitions
- Fix DRM output re-enable deadlock when opening laptop lid
- Reconcile DRM hotplug with deterministic controller allocation
- Force fresh DRM connector probes after hotplug
- Support display-only DRM devices alongside the rendering GPU
- Separate DRM runtime responsibilities into focused modules
- bump stuff
- bump

## [0.5.2](https://github.com/instantOS/instantWM/compare/v0.5.1...v0.5.2) - 2026-10-07

### Other

- fmt
- Fix IPC client wakeups and X11 drag test setup
- Defer DRM output changes while inactive and rescan on reactivation
- Merge branch 'dev'

## [0.5.1](https://github.com/instantOS/instantWM/compare/v0.5.0...v0.5.1) - 2026-10-07

### Changed

- separate core transitions from native projection
- enforce explicit compositor borrows and typed backend ownership
- own graphics and borrow scene data independently
- own WM and enforce model dispatch borrows statically
- simplify shared policy access without weakening borrows
- narrow helper inputs and remove data shortcuts
- make layout execution explicit and separate projections

### Fixed

- resolve named SVG and PNG tray icons
- unify tray monitor policy and correct X11 orientation

### Other

- clean up agents md
- Refactor client operations around monitor ownership
- Fix cross-monitor redraws and global window stacking
- bump stuff

## [0.5.0](https://github.com/instantOS/instantWM/compare/v0.4.0...v0.5.0) - 2026-10-02

### Added

- multi monitor tiled dragging support

### Changed

- keep initial lid state in DRM input setup

### Fixed

- mpv floating resize
- disable internal displays when docked lid closes

### Other

- Unify Wayland resize intent and configure lifecycle
- bump stuff
- Merge branch 'dev' of https://github.com/instantOS/instantWM into dev

## [0.4.0](https://github.com/instantOS/instantWM/compare/v0.3.3...v0.4.0) - 2026-09-30

### Added

- bump to wl compositor v6
- make focus boundary behavior configurable
- expand ~ in include paths

### Changed

- monitors own their clients
- enforce monitor-owned client collections

### Fixed

- treat includes as a loader directive, not a config value
- mutex gone
- derive rule and center geometry from the work area

### Other

- fix X11 resize thrashing
- Separate X11 resize requests from Wayland commits
- Make tag count explicit and show active tags beyond bar baseline
- Merge origin/dev and preserve tag bar changes
- Refactor named actions and unify config effects
- make monitor client collections private, drop Deref wrappers
- Merge branch 'dev' of ufr:~/stuff/instantWM into dev
- Merge branch 'monitor-owned-clients' of ufr:~/stuff/instantWM into dev
- fix deferred area selection
- move CI to ubuntu 26.04
- add Amp orb setup scripts
- Merge branch 'main' of ufr3:~/stuff/instantWM into dev
- Merge branch 'dev' of ufr3:~/stuff/instantWM into dev

## [0.3.3](https://github.com/instantOS/instantWM/compare/v0.3.2...v0.3.3) - 2026-09-25

### Changed

- output management was too long and mixing concerns
- redundant methods
- collapse alt-tag state into config and unify toggle paths
- share runtime-config writes between IPC and named actions
- per-view bar visibility as a session override over config
- less redundant ID lookups

### Fixed

- flipped screen recording
- stale session variable stuff
- create bar windows for hot plugged monitors
- update tests for typed config and action APIs
- migrate callers to generic pointer captures
- refresh RandR snapshot only after successful modeset
- finish typed action CLI cleanup and formatting
- preserve window borders by default
- drop dead animation suppression from toggle_bar
- address some bozos

### Other

- Merge branch 'main' of https://github.com/instantOS/instantWM
- Merge branch 'fix-x11-mon' into dev
- Refactor display and status notifier modules
- Refactor monitor UI metrics and clear all clippy warnings
- dedupe rules
- Add display mirroring across outputs
- Add hooks for monitor hotplug events
- Checkpoint existing agent work: typed actions and IPC
- Checkpoint existing agent work: bar rendering pipeline
- Checkpoint existing agent work: output request pipeline
- Checkpoint existing agent work: layout transitions
- Merge output pipeline refactor
- Revert "fix(x11): preserve window borders by default"
- Merge actions and IPC refactor
- restore structured TOML action syntax
- Merge dev into bar rendering continuation
- Finish bar rendering and state cleanup
- Merge bar rendering and interaction refactor
- Merge dev into layout transitions continuation
- Finish layout transition refactor integration
- Merge layout transitions refactor
- make runtime toggles persistent via TOML
- make tags configurable — names, icons, and introspection
- per-output tag display policy with a configurable cell count
- cargo clippy
- add BOZOs
- more BOZOs
- Propagate keyboard layout application failures across backends
- Harden rectangle clipping and clarify focus APIs
- Dedupe ctx creation
- Extract shared bar rasterization into backend-neutral Canvas and image types
- Unify color schemes across bar backends
- clarify foreground/background terminology
- Handle degenerate Wayland output sizes safely
- Type keyboard modifiers and keysyms across backends
- Normalize keysyms when matching X11 bindings
- Implement focus operations directly on the Wayland backend
- Move focus cycle ordering into Monitor

## [0.3.2](https://github.com/instantOS/instantWM/compare/v0.3.1...v0.3.2) - 2026-09-21

### Fixed

- mpv freezes

### Other

- bump stuff
- upgrade CI to ubuntu 26
- Merge branch 'main' into dev

## [0.3.1](https://github.com/instantOS/instantWM/compare/v0.3.0...v0.3.1) - 2026-09-21

### Fixed

- CI

## [0.3.0](https://github.com/instantOS/instantWM/compare/v0.2.1...v0.3.0) - 2026-09-21

### Added

- more rules

### Fixed

- keep keyboard focus on the lock surface while the session is locked
- better lock sceren tests

### Other

- parallelize more
- Merge branch 'fix/session-lock-keyboard-focus' into dev
- Merge branch 'dev' of https://github.com/instantOS/instantWM into dev
- add more lock tests
- Merge branch 'main' into dev

## [0.2.1](https://github.com/instantOS/instantWM/compare/v0.2.0...v0.2.1) - 2026-09-19

### Changed

- optimize mem usage
- remove separate loop
- unify more X11 and Wayland Mouse stuff
- X11 bar

### Fixed

- failing dbus stuff
- tests
- drag animations and bar ordering
- reverse mouse stuff

### Other

- make mouse drag preview respect animation setting
- fix game cursor oddness
- Performance fixes in rendering and keyboard layouts
- some fixes
- better color typing
- remove legacy SchemeWin enum
- refactor for separation of concerns
- migrate off blacksmith
- Merge branch 'dev' of github.com:instantOS/instantWM into dev
- bump smithay
- new readme
- document ubuntu deps
- better default binds and names
- add gaps keybinds
- fix top bar button pressing
- bump stuff
- fix ghost windows on X11
- route X11 grab events through one dispatcher and recover stale clients
- CI testing deps
- bump
- Merge branch 'dev' of ufr:~/stuff/instantWM into dev
- Fix X11 mode selection and clean stale Wayland sessions
- Use RandR APIs to list X11 monitor modes
- Merge branch 'dev' of https://github.com/instantOS/instantWM into dev
- reapply settings upon restart
- fix bar not hiding correctly on X11
- Merge branch 'main' into dev

## [0.2.0](https://github.com/instantOS/instantWM/compare/v0.1.24...v0.2.0) - 2026-09-03

### Added

- implement proper shortcut inhibition protocol
- support drawing tablets

### Fixed

- support 2d monitor layouts
- hot plugging and replugging a monitor disappeared windows

### Other

- implement keyboard inhibition recovery flow
- some performance enhancements
- fix hover state thingy
- fix cursor hint thingy
- add pointer warp protocol
- add support for sync protocol thingy
- fix dma thingy and add another protocol
- speed up some stuff
- init support for hot-plugging
- add focus IPC command
- Merge branch 'dev' of https://github.com/instantOS/instantWM into dev
- fix weird transition behavior
- Merge branch 'dev' of github.com:instantOS/instantWM into dev
- fix wayland multi monitor rendering/hit testing issues
- fix instantMENU spawning on the wrong monitor
- fix cursor rebasing
- bump stuff
- fix cursor void and selection presentation

## [0.1.24](https://github.com/instantOS/instantWM/compare/v0.1.23...v0.1.24) - 2026-09-01

### Other

- unify and fix some stuff
- refactor display var handling
- Merge branch 'dev' of github.com:instantOS/instantWM into dev
- bump stuff
- fix old games: tty and configure req
- fix build
- Merge branch 'dev'

## [0.1.23](https://github.com/instantOS/instantWM/compare/v0.1.22...v0.1.23) - 2026-08-31

### Changed

- unify button press policy dispatch across X11 and Wayland

### Other

- fix missing X11 hover offer
- Merge branch 'main' of github.com:instantOS/instantWM
- refactor cursor ownership
- remove redundant structs
- deduplicate color structs
- make bottom bar a global setting
- fix nerd font icon spacing
- improve font rendering performance
- fix nerd font spacing again
- fix icon size spacing relation
- gap resizing stuff
- fix systray correctness bugs
- new instantmenu systray backend
- Merge branch 'dev' of https://github.com/instantOS/instantWM into dev
- fix session startup stuff
- border width
- Merge branch 'dev' of github.com:instantOS/instantWM into dev
- fix systray latency
- dedupe
- fix new systray correctness
- remove old smoke test
- change default for smart gaps
- better systray value handling
- remove old spec
- add power management protocol
- bump stuff
- refactor huge files
- fix typo
- fmt

## [0.1.22](https://github.com/instantOS/instantWM/compare/v0.1.21...v0.1.22) - 2026-08-25

### Changed

- make types layer backend- and bar-free

### Fixed

- hide/show windows immediately after switching tag, not just with window round trips

### Other

- make systray more backend agnostic
- fix x11 drawing bug
- harden IPC, fix logging
- harden socket stuff
- refactor some backend abstraction stuff
- fix bugs
- align x11 and wayland capabilities
- slop bugfixes
- rearchitecture some selection stuff
- consolidate redundant structs
- remove forwarding accessors
- narrow stuff
- bump deps
- fix redundant X11 round trips
- performance optimize the X11 backend
- fix X11 bugs
- init X11 touch screen support
- change default color scheme
- Merge branch 'dev' of github.com:instantOS/instantWM into dev
- redo font rendering
- new separator color field
- Merge branch 'dev'

## [0.1.21](https://github.com/instantOS/instantWM/compare/v0.1.20...v0.1.21) - 2026-08-17

### Other

- remove redundant commands
- Merge branch 'dev'
- replace specialnext with tmp rules
- Merge branch 'dev' of github.com:instantOS/instantWM into dev
- fix pending rule bugs
- fmt

## [0.1.20](https://github.com/instantOS/instantWM/compare/v0.1.19...v0.1.20) - 2026-08-09

### Fixed

- wayland positioning fix
- animate stationary-center Wayland resizes
- preserve Wayland resize anchors through commits
- animate the farther-moving resize edge
- hide Wayland shrinks outside outputs
- grow Wayland surfaces outside outputs
- tolerate mostly offscreen Wayland resizes

### Other

- fix animation pacing, optimize maximized thingy
- bump stuff
- add more help text
- rename misnomer option
- fix weird animation stuff
- Merge branch 'dev' of github.com:instantOS/instantWM into dev
- fmt
- remove dead code
- fix busy systray icon fetch
- replace buggy center anchoring
- unify some stuff
- better model resize timing
- optimize redundant ops
- fix spawn flash
- add mic mute keybind
- bump deps
- dedupe randr
- unify drm/winit more
- unify screen capture
- fix focus history thing
- fix floating transition thingy
- remove defunct bar position feature
- fix sidebar drag
- make input more backend agnostic
- add bottom bar
- init bottomdrag gesture and fix super + right click drag
- fix resize drag thingy
- init bottom drag
- bar indicator
- more gestures
- refactor gestures
- add border marker thingy
- fix gesture color preview
- more consistent naming
- rename function
- refactor wm mode
- init display config protocol
- refactor output config
- some renames
- fix full screen spawn bug
- dedupe prior refactor
- less mutex

## [0.1.19](https://github.com/instantOS/instantWM/compare/v0.1.18...v0.1.19) - 2026-08-02

### Changed

- rename misnomers
- remodel scratchpad

### Other

- fix deps
- Merge branch 'main' of github.com:instantOS/instantWM
- refactor very long function
- Merge branch 'dev' of github.com:instantOS/instantWM into dev
- refactor huge file
- refactor huge client file
- better maximized reordering
- add failing UX test to repro issue
- introduce focus history
- bump stuff
- Merge branch 'main' into dev
- add keybind action sequence support
- clippy fix
- add bar padding
- fix border rendering using the wrong geometry
- fix double lookup
- add early guard
- make animation speed configurable, fix jumpy animations
- refactor huge monolith function
- avoid bar layout recomputation
- test new distribute_cells
- remove dead fields
- remove dead code
- implement status command suspension
- fix animation duration types, decrease default speed
- more explicit status suspend semantics
- fix animation sliding flashing the wallpaper
- unify window spawn animation
- fix tag slide animation
- fix overview UX papercuts

## [0.1.18](https://github.com/instantOS/instantWM/compare/v0.1.17...v0.1.18) - 2026-07-27

### Changed

- struct for readability

### Other

- fix layer shell focus and z order shenanigans
- refactor focus logic on wayland
- fix focus regressions
- more sensible scratchpad sizing
- fix xwayland regression and ghost window
- fix cursor compositor gap
- add instantWM graphical session target
- add ins clip
- bump smithay
- fix weird race thing
- remove unneeded hack
- fix focus being wack after file selection popup over maximized windows
- no double negation
- rename
- on screen keyboard support
- fix umlaut issue
- fix odd hover state
- remove dead code
- fix frozen animated cursor
- Merge branch 'main' into dev ```
- optimize candidate collection
- Merge branch 'dev' of github.com:instantOS/instantWM into dev
- pointer movement memoization
- move some x11 stuff
- some renames
- share tiling normalization logic
- refactor tree
- better tree normalization
- remove size from normalization
- model fullscreen transition better
- fix crash when too many windows with min sizes
- fix double update thingy
- better model all fulscreen transitions
- notify clients of their max/floating state
- rework maximize sync thingy
- trim unused transitions
- clippy fixes

## [0.1.17](https://github.com/instantOS/instantWM/compare/v0.1.16...v0.1.17) - 2026-07-25

### Other

- fmt

## [0.1.16](https://github.com/instantOS/instantWM/compare/v0.1.15...v0.1.16) - 2026-07-24

### Changed

- better cursor matching

### Fixed

- animation timing with many clients

### Other

- more sane arrow key/vim key behavior
- Merge branch 'main' of github.com:instantOS/instantWM
- unify stuff following
- fix maximized focus direction
- remove legacy layouting code
- fix overview and also suggest more candidates
- deduplicate stuff
- better directional moving UX
- fix maximized drags
- overview redesign
- better tree cycling
- fix scratchpad classifier
- dedupe helpers
- fix overview
- fix sessions
- Merge branch 'dev'
- add i3status hover over and proper lock screen support
- ins settings launcher
- fix DM sessions
- fix invalid x11 state
- fix X11 cursor changes
- new default binds
- fix X11 ghost windows
- do not expose multiple ways of writing stuff
- fix wayland fullscreen requestss
- fix wayland firefox fullscreen
- prevent future client mode regressions
- address review agent feedback
- redo bar_position
- replace redundant lookups
- clearer names
- fix X11 IPC lag
- remove redundant checks with better models
- fix cursor reloading
- fix X11 systray
- fix x11 systray interaction
- better mouse following focus options
- fmt
- better default commands handling

## [0.1.15](https://github.com/instantOS/instantWM/compare/v0.1.14...v0.1.15) - 2026-07-20

### Other

- rework e2e testing
- fix odd status behavior
- bump Actions versions
- Merge branch 'main' of github.com:instantOS/instantWM

## [0.1.14](https://github.com/instantOS/instantWM/compare/v0.1.13...v0.1.14) - 2026-07-15

### Fixed

- xwayland regression
- remove redundant draws/wakeups

### Other

- narrow xwayland redraws
- better IPC list
- Merge branch 'dev' of github.com:instantOS/instantWM into dev
- fix regression: clicking on xwayland windows does nothing

## [0.1.13](https://github.com/instantOS/instantWM/compare/v0.1.12...v0.1.13) - 2026-07-14

### Other

- stackdirection
- narrow function signature
- reinvent less parts of smithay
- remove legacy compat code
- float movement hotkeys
- xembed compliance
- remove unused code
- remove more unused code
- less deferred option handling
- better option handling
- eliminate client manager
- more expect instead of unwrap
- Merge branch 'main' of github.com:instantOS/instantWM
- fix instantwm build
- Merge branch 'main' of https://github.com/instantOS/instantWM
- Merge branch 'main' into dev
- IPC theme setting
- fix focus conflicts
- add shade colors
- fix clicking on mako notifs
- fix screen edges registering as root
- rework systray
- better systray compat
- make systray more backend agnostic
- more explicit bar state transitions
- better status notifier lifecycle management

## [0.1.12](https://github.com/instantOS/instantWM/compare/v0.1.11...v0.1.12) - 2026-07-11

### Changed

- break up globals thingy

### Other

- fix pkgbuild
- remove unused context layer
- move stuff
- split into different backends
- fix wrong derivations
- init rearch plan
- more methods
- fmt
- more type safe
- less smelly bounds checking
- fix leftover c smells
- better variable names
- move client function
- remove workaround
- more safe moving
- extract logic
- more idiomatic monitor handling
- fix monitor regression
- fix cursor reset
- consolidate border handling
- add missing dep
- Merge branch 'dev' of github.com:instantOS/instantWM into dev
- more Point usage
- narrow more functions
- more narrowing
- remove dead code
- rename functions to be more clear
- better imports
- premade color schemes
- better theme ergonomics
- do not swallow error
- improve nerd font sizing
- fix nerd font spacing
- fix wrong initial firefox size

## [0.1.11](https://github.com/instantOS/instantWM/compare/v0.1.10...v0.1.11) - 2026-06-15

### Other

- fix config bug
- change up layout thingy
- add missing layouts
- Merge branch 'dev' of https://github.com/instantOS/instantWM into dev
- run cargo fmt

## [0.1.10](https://github.com/instantOS/instantWM/compare/v0.1.9...v0.1.10) - 2026-06-07

### Other

- speed up arch package build

## [0.1.9](https://github.com/instantOS/instantWM/compare/v0.1.8...v0.1.9) - 2026-06-02

### Other

- fix wrong dependency name

## [0.1.8](https://github.com/instantOS/instantWM/compare/v0.1.7...v0.1.8) - 2026-06-01

### Other

- fix source tarball

## [0.1.7](https://github.com/instantOS/instantWM/compare/v0.1.6...v0.1.7) - 2026-05-31

### Other

- add ipc config manipulation
- Merge branch 'main' of github.com:instantOS/instantWM
- better config ipc side effects
- fix CI again
- better config set side effects

## [0.1.6](https://github.com/instantOS/instantWM/compare/v0.1.5...v0.1.6) - 2026-05-30

### Other

- fix cross compile again?

## [0.1.5](https://github.com/instantOS/instantWM/compare/v0.1.4...v0.1.5) - 2026-05-28

### Other

- fix ARM

## [0.1.4](https://github.com/instantOS/instantWM/compare/v0.1.3...v0.1.4) - 2026-05-27

### Other

- fix CI merge commit ignorance
- refactor CI into scripts
- refactor more
- fix deps

## [0.1.3](https://github.com/instantOS/instantWM/compare/v0.1.1...v0.1.3) - 2026-05-26

### Changed

- complete command queue migration and fix compilation errors

### Other

- fix clap for swapescape
- more unified accessors
- Merge branch 'dev' of https://github.com/instantOS/instantWM into dev
- fmt
- some renames
- remove redundant wrapper
- fix divide by zero
- fix sliding animation
- remove redundant field
- smaller resize API surface
- more robust IPC handling
- Merge branch 'dev' of github.com:instantOS/instantWM into dev
- fix maxed out CPU on drm
- remove old plan
- refactor long wayland functions
- refactor insanely long DRM function
- fix CPU spin
- add design spec: idempotent wayland backend methods
- clarify request_render: always set flag, only skip ping
- fix redundant work
- Merge pull request #251 from instantOS/release-plz-2026-04-12T13-07-16Z
- Merge branch 'main' of github.com:instantOS/instantWM
- fix pkgbuild
- remove redundant param
- use rect in more places
- deduplicate fullscreen
- better output update
- some moving around and renaming
- more stable monitor identifiers
- refactor long function
- unify direction types
- fix reload on wayland
- fix smithay version
- configurable bar height
- deduplicate wayland reloading
- fix drag and drop icon not disappearing
- more TagMask usage
- more stable layout code
- unify high level resize API
- introduce instantwmctl quit
- live reloading for status command
- simplify status process handling
- better stacking semantics
- even better stacking semantics
- better X11 batching
- fix tiled history not being kept
- add window protocol to IPC info
- fix chrome being accidentally tiled
- fix floating spawning off-screen
- better float spawning
- track animation position separately
- handle idle notify
- merge overlay into scratchpad
- clean up new scratchpad logic
- more encapsulation
- simplify bar thread communication
- remove legacy overlay and color APIs
- use more Rect
- no more needless int
- unify startup
- shared renderer attach
- fix layout stack interfering with z ordering
- refactor wayland bar
- fix hover focus
- fix grim image capture
- more idiomatic resize hover state
- better mode data structures
- some simplifications to new floating mode data structure
- better mouse button x11 management
- add design spec for backend-agnostic mode transitions
- remove redundant field from monitor
- clean up needless int bool thingy
- add implementation plan for backend-agnostic mode transitions
- Merge branch 'dev' of http://ubuntu.taila275e.ts.net:3000/beelink/instantWM into dev
- clearer exports
- better hover offer state machine
- more consistent accessors
- more interface segregation
- shared hit testing
- add exec config
- better shared startup
- migrate to `ins assist`
- fix layer surface clicks
- fix animation hack thing
- remove old layouts
- fix overview mode
- fix performance issue
- fix more performance
- more optimized hit detection
- fix firefox video regression
- avoid hashing systray icons all the time
- fix CI again
- update smithay
- make right click menus occlude borders
- more unified wayland and x11 minimize
- refactor button dispatch
- less needless indirection
- clean up double lookups
- introduce Point struct
- cleaner methods
- more point usage
- some cleanups
- remove redundant checks
- implement resize requests for xwayland
- add pointer restraint support
- fix minecraft
- fix deadlock
- simplify refactor
- better wayland session
- fix border width being 0
- fix scroll regression
- less mouse cursor side effects
- fix minecraft spawn position
- remove redundant locale check
- better client state transitions
- clean up redundant backend specific stuff
- upgrade deps
- fix git smithay not working
- dedupe, fix name
- update deps
- finally fix minecraft
- remove hacky non working minecraft fix
- add focus_fix plan
- less god struct
- make xwayland focus bugs harder to introduce
- nicer tagmask methods
- more methods instead of free functions
- less duplication
- remove unnecessary corectx arg
- update plan
- cargo fmt
- fix tag index bug
- cleaner overview state machine
- fix xwayland DnD
- remove unneeded params
- more methods
- remove dead code
- backend agnostic set fullscreen
- fix dmenu hit testing
- remove old plans
- move some X11 stuff
- more idiomatic enum use
- better backend abstraction
- narrow function params
- more narrowing
- more narrowing, globals instead of ctx
- remove unnecessary backend wrapper functions
- make snapping more readable
- more typesafe X11 cursors
- remove unneeded wrapper
- unify drag interactions more
- add way to list layouts
- some cleanup
- fix too many ways to access the same thing
- improve rendering performance
- fix arm cross compile
- introduce waybar/quickshell bar support in layouting
- implement ext-workspace-v1
- Merge branch 'main' into dev
- improve performance of ext-workspace-v1
- fix stale bars being used
- fix external bar and internal bar colliding
- fix leaked keybinds
- eliminate backendref
- more compile time backend checks
- fix ext workspace protocol
- fix workspaces always shown
- init gaps support
- fix middle click close
- port some layouts to new gaps supporting structure
- convert all layouts
- switch away from release-plz
- add contributing md
- harden CI
- formatting
- add check and fmt recipes
- add ewmh tag support
- more spec aligned ewmh
- Merge pull request #252 from instantOS/release/version-bump
- ignore aider
- fix CI

## [0.1.2](https://github.com/instantOS/instantWM/compare/v0.1.1...v0.1.2) - 2026-05-25

### Changed

- complete command queue migration and fix compilation errors

### Other

- fix clap for swapescape
- more unified accessors
- Merge branch 'dev' of https://github.com/instantOS/instantWM into dev
- fmt
- some renames
- remove redundant wrapper
- fix divide by zero
- fix sliding animation
- remove redundant field
- smaller resize API surface
- more robust IPC handling
- Merge branch 'dev' of github.com:instantOS/instantWM into dev
- fix maxed out CPU on drm
- remove old plan
- refactor long wayland functions
- refactor insanely long DRM function
- fix CPU spin
- add design spec: idempotent wayland backend methods
- clarify request_render: always set flag, only skip ping
- fix redundant work
- Merge pull request #251 from instantOS/release-plz-2026-04-12T13-07-16Z
- Merge branch 'main' of github.com:instantOS/instantWM
- fix pkgbuild
- remove redundant param
- use rect in more places
- deduplicate fullscreen
- better output update
- some moving around and renaming
- more stable monitor identifiers
- refactor long function
- unify direction types
- fix reload on wayland
- fix smithay version
- configurable bar height
- deduplicate wayland reloading
- fix drag and drop icon not disappearing
- more TagMask usage
- more stable layout code
- unify high level resize API
- introduce instantwmctl quit
- live reloading for status command
- simplify status process handling
- better stacking semantics
- even better stacking semantics
- better X11 batching
- fix tiled history not being kept
- add window protocol to IPC info
- fix chrome being accidentally tiled
- fix floating spawning off-screen
- better float spawning
- track animation position separately
- handle idle notify
- merge overlay into scratchpad
- clean up new scratchpad logic
- more encapsulation
- simplify bar thread communication
- remove legacy overlay and color APIs
- use more Rect
- no more needless int
- unify startup
- shared renderer attach
- fix layout stack interfering with z ordering
- refactor wayland bar
- fix hover focus
- fix grim image capture
- more idiomatic resize hover state
- better mode data structures
- some simplifications to new floating mode data structure
- better mouse button x11 management
- add design spec for backend-agnostic mode transitions
- remove redundant field from monitor
- clean up needless int bool thingy
- add implementation plan for backend-agnostic mode transitions
- Merge branch 'dev' of http://ubuntu.taila275e.ts.net:3000/beelink/instantWM into dev
- clearer exports
- better hover offer state machine
- more consistent accessors
- more interface segregation
- shared hit testing
- add exec config
- better shared startup
- migrate to `ins assist`
- fix layer surface clicks
- fix animation hack thing
- remove old layouts
- fix overview mode
- fix performance issue
- fix more performance
- more optimized hit detection
- fix firefox video regression
- avoid hashing systray icons all the time
- fix CI again
- update smithay
- make right click menus occlude borders
- more unified wayland and x11 minimize
- refactor button dispatch
- less needless indirection
- clean up double lookups
- introduce Point struct
- cleaner methods
- more point usage
- some cleanups
- remove redundant checks
- implement resize requests for xwayland
- add pointer restraint support
- fix minecraft
- fix deadlock
- simplify refactor
- better wayland session
- fix border width being 0
- fix scroll regression
- less mouse cursor side effects
- fix minecraft spawn position
- remove redundant locale check
- better client state transitions
- clean up redundant backend specific stuff
- upgrade deps
- fix git smithay not working
- dedupe, fix name
- update deps
- finally fix minecraft
- remove hacky non working minecraft fix
- add focus_fix plan
- less god struct
- make xwayland focus bugs harder to introduce
- nicer tagmask methods
- more methods instead of free functions
- less duplication
- remove unnecessary corectx arg
- update plan
- cargo fmt
- fix tag index bug
- cleaner overview state machine
- fix xwayland DnD
- remove unneeded params
- more methods
- remove dead code
- backend agnostic set fullscreen
- fix dmenu hit testing
- remove old plans
- move some X11 stuff
- more idiomatic enum use
- better backend abstraction
- narrow function params
- more narrowing
- more narrowing, globals instead of ctx
- remove unnecessary backend wrapper functions
- make snapping more readable
- more typesafe X11 cursors
- remove unneeded wrapper
- unify drag interactions more
- add way to list layouts
- some cleanup
- fix too many ways to access the same thing
- improve rendering performance
- fix arm cross compile
- introduce waybar/quickshell bar support in layouting
- implement ext-workspace-v1
- Merge branch 'main' into dev
- improve performance of ext-workspace-v1
- fix stale bars being used
- fix external bar and internal bar colliding
- fix leaked keybinds
- eliminate backendref
- more compile time backend checks
- fix ext workspace protocol
- fix workspaces always shown
- init gaps support
- fix middle click close
- port some layouts to new gaps supporting structure
- convert all layouts
- switch away from release-plz
- add contributing md
- harden CI
- formatting
- add check and fmt recipes

## [0.1.1](https://github.com/instantOS/instantWM/compare/v0.1.0...v0.1.1) - 2026-04-12

### Added

- add PertagState and TagNames types

### Fixed

- *(ci)* add missing X11/Wayland/DRM development libraries to release-plz workflow
- fix adjacent tag scroll
- fix animation being odd
- fix animation race condition
- fix CI again
- fix CI
- fix screen lock on wayland
- fix race condition
- fix animation race condition
- fix redundant function
- fix redundant id -> monitor -> id round trips
- fix tile layout
- fix release-plz
- fix monitor unplugs
- fix cleanup bugs
- fix xdg focus
- fix fullscreen weirdness
- fix activation for fuzzel
- fix focus client order
- fix firefox freeze?
- fix bar titles not updating
- fix flicker on xwayland
- fix bar showing on fullscreen windows
- fix animation regression
- fix size hints being handled wrong
- fix mako xdg client activation
- fix scrolling
- fix things briefly having the wrong size
- fix bar performance
- fix fuzzel steal
- fix naming
- fix fullscreen on X11
- fix crash
- fix overview and x11 animations
- fix left/right tag
- fix dragging on X11
- fix backend messing with selection
- fix drop animation
- fix X11 animation boundary
- fix right/left view scroll
- fix scratchpads
- fix scratchpad resets
- fix scratchpads behaving odd
- fix monocle again?
- fix focus shifting on monocle layout
- fix hue shift on tray colors
- fix deferred resize handling
- fix winit calloop source
- fix accidental rofi dispatch on mode reset
- fix rofi and desktop binds conflict
- *(scratchpad)* properly map and unmap scratchpad windows
- *(scratchpad)* properly map and unmap scratchpad windows
- fix gtk clients not spawning
- fix rotation
- fix wl-copy causing layout shifts
- fix list command
- fix rofi crash
- fix layer shell focus
- fix right click popups
- fix ordering?
- fix public
- fix test
- fix restack after focus_stack
- fix refcell usage
- fix scattered focus logic
- fix shiiiit
- address clippy warnings and errors
- fix drag stuff
- correct cursor z-ordering in winit backend
- fix no default cursor
- fix ignored stuff
- fix flipped image
- fix dmenu mouse input
- fix layer shell keeping focus after dying
- fix cursors
- fix xinerama
- fix cursor stuff
- fix unnecessary reborrow
- fix build
- Ensure proper fullscreen rendering without borders
- Ensure proper fullscreen rendering without borders
- Ensure proper fullscreen rendering without borders
- fix dmenu regressions
- *(wayland)* route input events to subsurfaces properly
- fix bar drag
- fix gtk3 interference
- fix bar hover bug
- fix hover focus offer
- fix stuff?
- fix z order
- fix drag stacking
- fix input
- fix hover state?
- fix natural scroll
- fix key delay
- fix input processing
- fix dispatch bruh
- fix dmenu surpressing shortcuts
- fix status bar rendering
- fix monitor geometry
- fix inconsistent winit
- fix
- fix stuff
- fix func signature
- fix script
- fix install script

### Other

- cleanup
- unify animation pipeline
- more unified queueing
- unify more windowing animations
- consolidate some animation logic
- better animation semantics
- more pertag mask progress
- delete apply_pertag_settings, use pertag_state for bar toggle
- more type safe monitor IDs
- law of demeter
- rename tcl
- rename some variables
- better release workflow
- release v0.1.0
- add default config for IPC
- ins assist bind
- less redundant lookups
- better initializing
- better launching
- sane spawn position for floating windows
- use git smithay
- cleaner dma
- better xwayland handling
- better xwayland support
- better instantwmctl resize
- add wlroots portal screen casting
- better screen recording
- redo animation system
- init scaling support for WM UI
- support relative monitor position
- refactor size hints
- better initial tag assignment
- Merge branch 'main' of github.com:instantOS/instantWM
- add floating heuristics
- add support for data protocols (better wl-copy)
- introduce dynamic default keybinds
- move hashing off the main thread
- deduplicate
- fmt
- Merge remote-tracking branch 'origin/somefixes' into performance
- no more self-ipc, and drop invalid bar frames
- improve powerline appearance
- better wayland multi monitor support
- better bar caching
- refactor X11 state handling
- cleaner bar drawing
- more tagmask usage
- reintroduce scroll view
- use default scratchpad name more
- better scratchpad cli
- more tagmask usage
- more clear tagmask api
- make scratchpad initial state configurable
- fmt
- refactor keybinds
- remove unneeded old system
- unify more stuff
- event based thingy
- reduce latency
- consolidate
- keep tag history
- make backends share more code
- migrate X11 to calloop
- add way to list monitor modes
- better mode escapes
- refactor wayland handlers
- support screen locking
- remove kill animation
- make wl-copy floating
- better scratchpad listing
- better scratchpad make
- nicer transform enum
- init output config
- implement an idle inhibitor
- empty ack handler
- more delegate
- carry over optimization from niri
- better action json output
- nicer ctl
- use bincode
- refactor instantwmctl
- update pattern matching on client
- use response enum
- init response enum
- better scratchpad info
- init json flag for instantwmctl
- add ignore-version-mismatches flag
- more intuitive
- better instantwmctl
- port over niri cursor improvements, handle maximize/minimize
- dmenu fix
- make cursor configurable
- refactor windowing on wayland
- add more missing cursors
- add missing cursor
- remove unnecessessary mode functionality
- remove duplication, fmt
- generic mode toggle
- remove legacy mode command
- allow merging modes
- fold prefix thing into modes
- allow setting keybinds to none
- remove redundant queries
- less bloated parameters
- more simple params
- move reorder_client
- move drawing code
- wayland support for rules
- make rules toml configurable
- more unified urgency management
- rename is_urgent
- better general focus logic
- less backend side effects
- remove redundant logic
- make state not optional
- move modules
- less backend specific stuff in Wm
- remove unneeded wrapper
- get rid of useless re-exports
- make clippy happy
- more unified globals access patterns
- start unifying globals access
- no more linked list, biatch
- more idiomatic ring buffer
- remove old list mod
- clippy fixes
- migrate to Rust 2024, replace self rolled utf 8 decoder
- remove unused wrappers
- make clippy happy
- remove unused vars
- Move X11RuntimeConfig from globals.rs to backend/x11/mod.rs
- unify dragging more
- better IPC typesafety, less magic numbers
- remove old cursor type
- remove commands.rs
- refactor cursor styles
- less param bloat
- less awkward stuff
- more readable drag type
- refactor state machine
- more clear axis resize compute
- more over x11 functions
- cleaner monitor manager design
- add drm gesture support
- refactor input mod
- refactor mouse input
- unify pointer motion handling
- attempt another dmenu fix
- attempt dmenu focus fix
- better source of truth for selection
- better focus management
- remove old macros, enable tap to click
- detectable environment variables
- init dnd cursor icon support
- refactor drm/winit unification
- better xinerama
- more idiomatic colors
- less magic numbers
- reorganize more
- refactor X11 handling
- unify drm/winit more
- refactor mouse drag
- init bigger wayland refactor
- refactor borders
- remove duplicate rect type
- refactor border elements
- add randr support
- add new toplevel foreign protocol implementation
- ensure dbus session
- remove unused imports
- remove dead code
- remove unneeded trait
- simplify client manager callsites
- better encapsulation
- less huge god object
- Merge branch 'main' of github.com:instantOS/instantWM
- init drm wayland dbus systray watcher
- more desktop bindings
- Revert "Fix dmenu keyboard grab on Wayland"
- Merge pull request #227 from instantOS/fix-wayland-dmenu-keyboard-grab-7409422313332858039
- Fix Wayland XDG shell fullscreen requests
- remove old die stuff
- remove unnecessary wrappers
- remove old functions
- Merge pull request #222 from instantOS/fix-focus-fallback-on-close-17157674909013637571
- Fix window focus fallback and focus-on-spawn logic for Wayland and X11
- less unsafe
- better spawn behavior
- mark dirty performance improvements
- Refactor Wayland touchpad kinetic scrolling fix
- Fix Wayland touchpad kinetic scrolling by explicitly sending stop events
- Fix Wayland floating window stacking issues on hover and close
- Fix Wayland new window restacking z-order
- add guard area
- if hover resize
- add git commit to instantwmctl status
- more performance opts
- optimization
- performance optimizations
- update plans
- account for mode deletion edge case
- add live reloading
- better keybind macro
- improve action subcommand
- add mode IPC command
- add descriptions to modes
- better monitor identifiers
- more monitor config
- init runtime monitor options
- add insert capability to toml config
- init sway like modes feature
- add swapescape option
- remove unused vars
- Merge branch 'main' of github.com:instantOS/instantWM
- run desloppify
- process scroll sensitivity
- init instantwmctl mouse command
- better error message on instantwmctl
- more structured instantwmctl
- init instantwmctl status command
- better version hash generation
- detect protocol mismatches
- refactor IPC thingy
- better window IPC
- remove redundant stuff
- move cursor state
- unify cursor set and close window
- more unified animations
- more unification
- make more things backend agnostic
- unify cursor warping
- remove unneeded wrapper
- consolidate more bar logic
- deduplicate i3status handling
- better i3status support
- common bar drawing
- better scratchpad IPC
- make toml use decent layout fields
- better keyboard layout IPC
- systray width caching for X11
- remove old fields
- renames
- docs for actions
- dedupe IPC
- better IPC list
- init IPC actions
- better actions docs
- better default config serializer

## [0.1.0](https://github.com/instantOS/instantWM/releases/tag/v0.1.0) - 2026-04-08

### Fixed

- fix release-plz
- fix monitor unplugs
- fix cleanup bugs
- fix xdg focus
- fix fullscreen weirdness
- fix activation for fuzzel
- fix focus client order
- fix firefox freeze?
- fix bar titles not updating
- fix flicker on xwayland
- fix bar showing on fullscreen windows
- fix animation regression
- fix size hints being handled wrong
- fix mako xdg client activation
- fix scrolling
- fix things briefly having the wrong size
- fix bar performance
- fix fuzzel steal
- fix naming
- fix fullscreen on X11
- fix crash
- fix overview and x11 animations
- fix left/right tag
- fix dragging on X11
- fix backend messing with selection
- fix drop animation
- fix X11 animation boundary
- fix right/left view scroll
- fix scratchpads
- fix scratchpad resets
- fix scratchpads behaving odd
- fix monocle again?
- fix focus shifting on monocle layout
- fix hue shift on tray colors
- fix deferred resize handling
- fix winit calloop source
- fix accidental rofi dispatch on mode reset
- fix rofi and desktop binds conflict
- *(scratchpad)* properly map and unmap scratchpad windows
- *(scratchpad)* properly map and unmap scratchpad windows
- fix gtk clients not spawning
- fix rotation
- fix wl-copy causing layout shifts
- fix list command
- fix rofi crash
- fix layer shell focus
- fix right click popups
- fix ordering?
- fix public
- fix test
- fix restack after focus_stack
- fix refcell usage
- fix scattered focus logic
- fix shiiiit
- address clippy warnings and errors
- fix drag stuff
- correct cursor z-ordering in winit backend
- fix no default cursor
- fix ignored stuff
- fix flipped image
- fix dmenu mouse input
- fix layer shell keeping focus after dying
- fix cursors
- fix xinerama
- fix cursor stuff
- fix unnecessary reborrow
- fix build
- Ensure proper fullscreen rendering without borders
- Ensure proper fullscreen rendering without borders
- Ensure proper fullscreen rendering without borders
- fix dmenu regressions
- *(wayland)* route input events to subsurfaces properly
- fix bar drag
- fix gtk3 interference
- fix bar hover bug
- fix hover focus offer
- fix stuff?
- fix z order
- fix drag stacking
- fix input
- fix hover state?
- fix natural scroll
- fix key delay
- fix input processing
- fix dispatch bruh
- fix dmenu surpressing shortcuts
- fix status bar rendering
- fix monitor geometry
- fix inconsistent winit
- fix
- fix stuff
- fix func signature
- fix script
- fix install script
- fix missing deps
- fix release-plz: remove invalid token config and publish input
- fix CI: remove invalid Arch packages libgbm and libseat
- fix release OS
- fix deps
- fix release
- fix arch pkgbuild
- fix pkgbuild and arch
- fix float geo checks
- fix X11 drag restoration bug
- fix hardcoded mouse event rate
- fix hover resize offer
- fix layouts
- fix drag being shite
- fix
- fix deadlock
- fix border colors on X11
- fix duplicated drag loops
- fix focus drift
- fix dmenu focus
- fix warp
- fix resize direction on wayland
- fix drm freeze
- fix render ordering
- fix super right click on wayland
- fix space key
- fix super dragging
- fix clipboard on wayland
- fix egl gpu
- fix dmenu being rendered wrong on wayland
- fix z order
- fix flip
- fix cursor image
- fix cursor invisible
- fix flip and autostart
- fix confusing backend name
- fix geom
- fix wayland?
- fix bare metal issues
- fix X11 cursor?
- fix crash on quitting
- fix awful hack
- fixes
- fix compilation
- fix window occlusion
- fix systray
- fix old shite
- fix drm
- fix deprecated screenrecording stuff
- fix awkward construction
- fix minimize for wayland
- fix wayland/x11 floating restore
- fix lsp warnings
- fix dmenu focus reset
- fix keybinds
- fix resize offer triggering
- fix raise missing
- fix drag
- fix
- fix dragging
- fix unnecessary wrappers
- fix
- fix more errors
- fix get_layout
- fix drm backend
- fix restore
- fix focus on dragging window
- fix cursor reset
- fix client side movement
- fix drag move to bar
- fix unsafe
- fix default derive
- fix drag  cursor
- fix undersized windows
- fix rofi input
- fix kitty decorations
- fix drag on wayland
- fix zed
- fix rofi
- fix dmenu
- fix bar hover detection
- fix hover highlight staying behind when leaving window
- fix wayland bar size
- fix client kill
- fix title dragging on wayland
- fix shit
- fix double render
- fix drag tag on wayland
- fix popups on wayland
- fix initial tag thingy
- fix wayland hide thingy
- fix clicks
- fix visibility
- fix
- fix wayland hover animation
- fix wayland colors
- fix xorg drawing
- fix some wayland stuff
- fix flipped thingy
- fix layouting
- fix colors
- fix wayland bar
- fix bar
- fix flip
- fixes?
- fix stuff
- fix stuff?
- fix color
- fix keys being grabbed
- fix hover offer
- fix indirection
- fix tiling
- fix border hint
- fix parsing
- fix restack bug
- fix tag ownership
- fix bar chaos
- fix mistakes
- fix
- fixes
- fix borrow checker
- fixes
- fix monitor
- fix focus stuff
- fix events.rs
- fix more leave hover
- fix resize border thingy
- fix bar drag
- fix saving bar drop position
- fix dragging
- fix hidden bug
- fix systray
- fix closing
- fix dragging and clicking issues
- fix flickering
- fix status bar
- fix bar dragging
- fix warnings
- fix warnings
- fix sticky bug
- fix urgent
- fixes
- fix drop warnings
- fix better number types
- fix layouts
- fix bar
- fix stuff
- fix input
- fix buttonpress
- fix stuff
- fix bar
- fix shit
- fix bar
- fix systray
- fix stuff
- fix bar?
- fix deadlock
- fix stuff
- fix more stuff
- fix draw?
- fix segfault
- fix black screen
- fix bar
- fix kill
- fix command ids
- fix tags
- fix systray
- fix keyboard
- fix floating
- fix more
- fix
- fixes
- fix more
- fix client errors
- fix errors
- fix compiler issues
- fix main
- fix errors
- fix layouts
- fix cursor warp
- fixes
- fix events imports
- fix some stuff
- fix events
- fix drw
- fixes
- fix hover indicator and gesture bugs
- fix grab resize at the top
- fix hover moving not working anymore
- fix right click drag on top bar
- fix handle_bar_click
- fix instantwmctl lost functionality
- fix names
- fix

### Other

- add default config for IPC
- ins assist bind
- less redundant lookups
- better initializing
- better launching
- sane spawn position for floating windows
- use git smithay
- cleaner dma
- better xwayland handling
- better xwayland support
- better instantwmctl resize
- add wlroots portal screen casting
- better screen recording
- redo animation system
- init scaling support for WM UI
- support relative monitor position
- refactor size hints
- better initial tag assignment
- Merge branch 'main' of github.com:instantOS/instantWM
- add floating heuristics
- add support for data protocols (better wl-copy)
- introduce dynamic default keybinds
- move hashing off the main thread
- deduplicate
- fmt
- Merge remote-tracking branch 'origin/somefixes' into performance
- no more self-ipc, and drop invalid bar frames
- improve powerline appearance
- better wayland multi monitor support
- better bar caching
- refactor X11 state handling
- cleaner bar drawing
- more tagmask usage
- reintroduce scroll view
- use default scratchpad name more
- better scratchpad cli
- more tagmask usage
- more clear tagmask api
- make scratchpad initial state configurable
- fmt
- refactor keybinds
- remove unneeded old system
- unify more stuff
- event based thingy
- reduce latency
- consolidate
- keep tag history
- make backends share more code
- migrate X11 to calloop
- add way to list monitor modes
- better mode escapes
- refactor wayland handlers
- support screen locking
- remove kill animation
- make wl-copy floating
- better scratchpad listing
- better scratchpad make
- nicer transform enum
- init output config
- implement an idle inhibitor
- empty ack handler
- more delegate
- carry over optimization from niri
- better action json output
- nicer ctl
- use bincode
- refactor instantwmctl
- update pattern matching on client
- use response enum
- init response enum
- better scratchpad info
- init json flag for instantwmctl
- add ignore-version-mismatches flag
- more intuitive
- better instantwmctl
- port over niri cursor improvements, handle maximize/minimize
- dmenu fix
- make cursor configurable
- refactor windowing on wayland
- add more missing cursors
- add missing cursor
- remove unnecessessary mode functionality
- remove duplication, fmt
- generic mode toggle
- remove legacy mode command
- allow merging modes
- fold prefix thing into modes
- allow setting keybinds to none
- remove redundant queries
- less bloated parameters
- more simple params
- move reorder_client
- move drawing code
- wayland support for rules
- make rules toml configurable
- more unified urgency management
- rename is_urgent
- better general focus logic
- less backend side effects
- remove redundant logic
- make state not optional
- move modules
- less backend specific stuff in Wm
- remove unneeded wrapper
- get rid of useless re-exports
- make clippy happy
- more unified globals access patterns
- start unifying globals access
- no more linked list, biatch
- more idiomatic ring buffer
- remove old list mod
- clippy fixes
- migrate to Rust 2024, replace self rolled utf 8 decoder
- remove unused wrappers
- make clippy happy
- remove unused vars
- Move X11RuntimeConfig from globals.rs to backend/x11/mod.rs
- unify dragging more
- better IPC typesafety, less magic numbers
- remove old cursor type
- remove commands.rs
- refactor cursor styles
- less param bloat
- less awkward stuff
- more readable drag type
- refactor state machine
- more clear axis resize compute
- more over x11 functions
- cleaner monitor manager design
- add drm gesture support
- refactor input mod
- refactor mouse input
- unify pointer motion handling
- attempt another dmenu fix
- attempt dmenu focus fix
- better source of truth for selection
- better focus management
- remove old macros, enable tap to click
- detectable environment variables
- init dnd cursor icon support
- refactor drm/winit unification
- better xinerama
- more idiomatic colors
- less magic numbers
- reorganize more
- refactor X11 handling
- unify drm/winit more
- refactor mouse drag
- init bigger wayland refactor
- refactor borders
- remove duplicate rect type
- refactor border elements
- add randr support
- add new toplevel foreign protocol implementation
- ensure dbus session
- remove unused imports
- remove dead code
- remove unneeded trait
- simplify client manager callsites
- better encapsulation
- less huge god object
- Merge branch 'main' of github.com:instantOS/instantWM
- init drm wayland dbus systray watcher
- more desktop bindings
- Revert "Fix dmenu keyboard grab on Wayland"
- Merge pull request #227 from instantOS/fix-wayland-dmenu-keyboard-grab-7409422313332858039
- Fix Wayland XDG shell fullscreen requests
- remove old die stuff
- remove unnecessary wrappers
- remove old functions
- Merge pull request #222 from instantOS/fix-focus-fallback-on-close-17157674909013637571
- Fix window focus fallback and focus-on-spawn logic for Wayland and X11
- less unsafe
- better spawn behavior
- mark dirty performance improvements
- Refactor Wayland touchpad kinetic scrolling fix
- Fix Wayland touchpad kinetic scrolling by explicitly sending stop events
- Fix Wayland floating window stacking issues on hover and close
- Fix Wayland new window restacking z-order
- add guard area
- if hover resize
- add git commit to instantwmctl status
- more performance opts
- optimization
- performance optimizations
- update plans
- account for mode deletion edge case
- add live reloading
- better keybind macro
- improve action subcommand
- add mode IPC command
- add descriptions to modes
- better monitor identifiers
- more monitor config
- init runtime monitor options
- add insert capability to toml config
- init sway like modes feature
- add swapescape option
- remove unused vars
- Merge branch 'main' of github.com:instantOS/instantWM
- run desloppify
- process scroll sensitivity
- init instantwmctl mouse command
- better error message on instantwmctl
- more structured instantwmctl
- init instantwmctl status command
- better version hash generation
- detect protocol mismatches
- refactor IPC thingy
- better window IPC
- remove redundant stuff
- move cursor state
- unify cursor set and close window
- more unified animations
- more unification
- make more things backend agnostic
- unify cursor warping
- remove unneeded wrapper
- consolidate more bar logic
- deduplicate i3status handling
- better i3status support
- common bar drawing
- better scratchpad IPC
- make toml use decent layout fields
- better keyboard layout IPC
- systray width caching for X11
- remove old fields
- renames
- docs for actions
- dedupe IPC
- better IPC list
- init IPC actions
- better actions docs
- better default config serializer
- install deps
- do not require special token
- configure release plz not to do crates.io
- new debian files
- new deb build script
- init release pipeline
- init CI
- update readme
- organize scripts
- rename instantwm-rs
- move out rust
- remove old C code
- better default status
- Merge pull request #201 from instantOS/feat/unified-status-text-2906740452463338987
- Merge pull request #202 from instantOS/fix/double-client-lookups-12851667626280172314
- eliminate redundant client map lookups
- remove unnecessary wrapper
- move to lifecycle
- unify snapping between wayland and x11
- rename stuff
- cleaner window api
- remove unneeded wrappers
- if off-by-one error
- Merge branch 'main' of https://github.com/instantOS/instantWM
- more problems
- better helper method usage
- less unneccessary option
- unneccessary option
- remove unneeded function
- move functions
- move is_window_iconic
- remove unused shite
- use more TagMask
- better iterator
- dedupe
- move move_mouse_x11
- clean up mess
- remove duplication
- handle EWMH
- remove unneeded stuff
- better status support
- collect_tiled encapsulation
- Merge branch 'main' of github.com:instantOS/instantWM
- Merge pull request #198 from instantOS/feat/unified-ipc-status-bar-10398353351146917924
- Merge pull request #199 from instantOS/add-touchpad-mouse-settings-5262198193431169507
- refactor apply_float_change
- refactor title drag
- Merge branch 'main' of github.com:instantOS/instantWM
- Merge branch 'main' of github.com:instantOS/instantWM
- refactor drm run
- move x11 colorschemes out of shared globals
- rename more stuff
- less runtime color conversions
- some refactors to methods
- make keybinds more readable
- revert awful stuff
- Merge branch 'main' of https://github.com/instantOS/instantWM
- attempt render fix
- Refactor Wayland window state tracking to use a single source of truth
- make connection flushing typesafe
- refactor redundant stuff
- fmt
- unify drag loops
- deduplicate mouse loop functions
- update plans
- refactor drm run
- proper fix
- make use of wayland warp
- add cursor warp support to wayland
- add better logging and retries
- make more binds backend agnostic
- more backend agnostic resize
- init dunst support
- Merge branch 'main' of github.com:instantOS/instantWM
- refactor drm
- more robust GPU accelleration
- document
- unify some wayland logic
- unify smoke tests
- init wrapper
- init debug session
- clean up tech debt
- add wayland support for keyboard layouts
- more layout config
- init keyboard layout config
- keybind toml config
- clean up
- make up/down key agnostic
- remove redundant functions
- remove old wrapper
- more
- migrate more
- migrate more callsites
- more
- update more callsites
- more
- init moving backend specific data out of core
- refactor bar_position_at
- cleaner systray parsing
- init systray menu support
- init more systray
- clean up focus_soft
- more systray
- more systray and caching
- refactor focus
- init wayland systray and optimizations
- more modern scratchpad status
- clean up bar invalidation
- better bar invalidation
- simplify cfg
- use
- common commands in mod
- simplify cmd handling
- remove unnecessary wrappers
- remove unnecessary wrappers
- simplify colors
- more
- remove duplicate struct
- deduplicate more
- remove complicated color handling
- deduplicate more
- deduplicate floating state
- deduplicate more
- deduplicate drm
- some drm fixes
- handle more drm events
- drm wayland cursor rendering
- init making drm backend work better
- add move_mouse support to wayland
- wayland support for toggle_maximized
- more screen-recording support
- init screenshot support
- refactor rules
- show/hide dedupe
- more fixes
- update callers
- deduplicate
- remove dead code
- remove old wrapper
- make focus_last_client agnostic
- make focus last agnostic
- clean up scratchpad stuff
- clean up scratchpad stuff
- simplify scratchpad function
- more unified functions
- unify more keys
- unify center window
- unify
- backend agnostic slide animation
- backend agnostic shift
- deduplicate more
- remove old wrappers
- backend agnostic scale function
- move more
- move size hints
- upscale client wayland
- more fixes
- faster animation
- init wayland animation support
- move lifecycle to x11
- more X11 specific stuff
- compiles
- more plans
- more refactor
- remove painter dep from bar width
- remove painter from core ctx
- remove feature flags
- some fixes
- some fixes
- migrate more to new contexts
- migrate animation
- make high level functions match ctx
- more
- migrate more to new ctx
- migrate more to new ctx struct/enums
- migrate more
- start migration
- init migration plan
- refactor x11 state
- use more rect
- port over old ipc stuff
- cleaner ipc
- add quit command
- remove old shit
- init sessions
- use more rect
- remove dead code
- cleaner API and names
- more renames
- some cleanup
- use more abstraction
- consolidate selected_tags method
- refactor set_tags
- rename shite
- refactor wayland
- simplify monitor handling
- more modern layouts
- remove duplicated functions
- cleaner data structure
- rename better
- init clientmanager
- more modular
- clearer names
- remove old stuff
- refactor size hints
- init drm backend
- refactor
- occlude borders on wayland
- optimize state
- remove old stuff
- more efficient flushes
- improve performance
- better performance
- add hover resize support to wayland
- unify cursor handling
- deduplicate
- optimize performance
- implement layer shell protocol
- add xwayland support
- init X11 support
- gpu bar
- improve bar performance
- add cursor image support to wayland
- remove legacy stuff
- handle bar titles in wayland
- refactor wayland event loop
- refactor manage
- refactor wayland run
- better border render
- add example colors
- toml config instead of xresources
- type safe colors
- refactor main
- init drw refactor
- refactor compositor
- add popup support
- render wayland bar
- geometry tests
- init e2e script
- more bar
- geom command
- init wayland bar
- cosmic render
- init IPC
- smoke testing
- more fixes
- more primitives
- some fixes
- more wayland
- guarding
- more wayland
- init more wayland
- more windowId
- init clap, refactor
- correction
- init smithay
- more refactor
- init major refactor
- it works
- less magic number
- rename desktop keybinds
- add plans
- rename some stuff
- rename some vars
- better mouse button event handler
- simplify
- simpler monitor stuff
- cleaner monitor stuff
- draw off button
- less redundant queries
- improve bar clicks
- remove unused functions
- remove bad wrappers
- better error handling
- more ctx, init error propagation
- migrate more
- more
- some todos
- better error handling
- refactor types
- better patterns
- refactoring
- remove deprecated stuff
- more refactor
- more encapsulation
- cleaner monitor thingy
- more monitor refactor
- refactor overlay info
- init monitor refactor
- refactor overlay
- refactor update_geom
- remove redundant functions
- remove legacy wrappers
- init more dependency injection
- better button ergonomics
- simplify
- refactor animation
- simplify layouts
- init layoutkind
- better layout ergonomics
- better tag ergonomics
- use typesafe tagmask
- init tag ops refactor
- more fixes
- remove silly one-liners
- less arg
- simplify scratchpad thingy
- eliminame more arg patterns
- migrate more to closure based system
- init new closure based system
- direction enum
- cleanup
- some fixes
- better hover
- init porting mouse drag
- more deduping and porting
- rename cryptic vars
- init hover fix
- more refactor
- refactor and fixes
- better util usage
- refactor layout stuff
- more rect
- refactor scan
- simpler drw init
- more enums
- remove old stuff
- refactor bar detection
- refactor shit
- refactor move_mouse
- refactor drw
- dedupe shit
- more rect
- make clippy happy
- refactor tags
- refactor client rs
- refactor config rs
- refactor layouts
- refactor mouse
- refactor floating
- refactor mouse move
- distribute clients
- remove empty stubs
- rename status_text
- add TODOs
- sizehints struct
- selmon is not an option
- start fixing selmon
- extract util
- more rect
- more enum
- remove redundant fields
- separate tag type
- add rect utils
- rect fixes
- better arg handling
- init rect type
- better string handling
- proper strings
- use proper string types
- use typed schemes
- more tag refactor
- refactor more color schemes
- more tag refactors
- add color scheme types
- refactor tags
- less magic unsafe
- restructure layouts as trait
- remove unnecessary stuff
- bar x11 rs
- init status rs refactor
- init bar widgets
- refactor bar
- attempt layout symbol testing
- tags stuff
- handle create notify
- start fixing loop
- debug more
- change colors for testing
- migrate bar
- trace
- attempt fix
- traces
- add traces
- debug
- remove stubs
- it fucking compiles
- more fixes
- port over entrypoint
- add missing functions
- port over missing overlay and focus features
- port over xresources
- port over toggles
- port over push
- port over xcommands
- port over systray
- port over scratchpad
- port over overlay
- more fixes
- port over layouts
- port over most mouse behavior
- port over tags features
- port over floating
- port over bar drawing
- port over keyboard handling
- port over event loop
- port over more animations
- port over focus
- rewrite drw
- manual stuff
- corrections
- move declarations
- init mouse handlers
- port config rs
- port animation rs
- init client and focus port
- some type stuff
- more monitor logic
- more monitor logic
- init drw
- init monitor implementation
- init globals and utils
- init stuff
- more fixes
- some fixes
- init rust file structure
- init rust lib
- init experimental rust rewrite
- Merge branch 'dev' of github.com:instantOS/instantWM into dev
- make hover zone simpler
- add wmctl fmt
- redo instantwmctl scratchpad
- redo scratchpad feature
- ranger -> yazi
- less flatcase
- why was there foo???
- rename some functions
- rename get_blw
- less magic numbes
- less magic numbers
- multithreading in make
- more tidy
- clang-tidy
- use warp_into
- rename rounded to detail height
- deduplicate more right/left functions
- refactor animright/left
- less extern stuff
- lots of refactors
- deduplicate monitor edge snapping
- refactor notify event
- refactor duplicated functions
- even less magic number
- no magic numbers
- add back snapping
- Merge remote-tracking branch 'origin/refactor-instantwm-split-files-7799471381274186159' into dev
- Refactor instantwm.c into modular files and resolve conflicts
- Refactor instantwm.c into modular files
- Refactor instantwm.c into modular files
- fmt
- more globals fixes
- better globals handling
- deduplicate float logic
- rename some things
- actually use macros

### Removed

- removed outdated dupes
