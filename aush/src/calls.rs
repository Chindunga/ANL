//! The Aura Call List: every system command has a fixed one-byte call number.
//!
//! The number is the stable identity of a command. The shell resolves a typed
//! word to a call number with a binary search over two sorted, compile-time
//! tables (names, then familiar POSIX aliases), then dispatches on the number
//! with a single `match`, which compiles to a jump table. The same numbers are
//! reserved as the future user-mode syscall ABI.
//!
//! Call number layout: high nibble = group, low nibble = command.
//! `0x0_` help · `0x1_` files · `0x2_` search · `0x3_` people · `0x4_` system · `0x5_` windows
//! · `0x6_` tasks (user processes, signatures) · `0x7_` hardware · `0x8_` data (compression, digests) · `0x9_` apps (packages, permissions, services)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group { Help, Files, Search, People, System, Windows, Tasks, Hardware, Data, Apps }

impl Group {
    pub fn of(id: u8) -> Group {
        match id >> 4 { 1 => Group::Files, 2 => Group::Search, 3 => Group::People, 4 => Group::System, 5 => Group::Windows, 6 => Group::Tasks, 7 => Group::Hardware, 8 => Group::Data, 9 => Group::Apps, _ => Group::Help }
    }
    pub fn title(&self) -> &'static str {
        match self {
            Group::Help => "HELP", Group::Files => "FILES", Group::Search => "SEARCH",
            Group::People => "PEOPLE", Group::System => "SYSTEM", Group::Windows => "WINDOWS",
            Group::Tasks => "TASKS", Group::Hardware => "HARDWARE", Group::Data => "DATA", Group::Apps => "APPS",
        }
    }
    pub const ALL: [Group; 10] = [Group::Help, Group::Files, Group::Search, Group::People, Group::System, Group::Windows, Group::Tasks, Group::Hardware, Group::Data, Group::Apps];
}

pub struct CallDef {
    pub id: u8,
    pub name: &'static str,
    pub args: &'static str,
    pub about: &'static str,
    /// Familiar Unix name accepted for the same call ("" if none).
    pub alias: &'static str,
}

// Call numbers.
pub const CALLS_: u8 = 0x00;
pub const LOOK: u8 = 0x10;
pub const GO: u8 = 0x11;
pub const HERE: u8 = 0x12;
pub const READ: u8 = 0x13;
pub const NEW: u8 = 0x14;
pub const NEST: u8 = 0x15;
pub const PUT: u8 = 0x16;
pub const ADD: u8 = 0x17;
pub const DROP: u8 = 0x18;
pub const MOVE: u8 = 0x19;
pub const DUP: u8 = 0x1A;
pub const INFO: u8 = 0x1B;
pub const TREE: u8 = 0x1C;
pub const SHARE: u8 = 0x1D;
pub const SEAL: u8 = 0x1E;
pub const VOLUMES: u8 = 0x1F;
pub const SEEK: u8 = 0x20;
pub const INDEX: u8 = 0x21;
pub const ME: u8 = 0x30;
pub const PEOPLE: u8 = 0x31;
pub const BECOME: u8 = 0x32;
pub const UNLOCK: u8 = 0x35;
pub const LOCK: u8 = 0x36;
pub const VAULT: u8 = 0x37;
pub const AWAY: u8 = 0x38;
pub const LEAVE: u8 = 0x59;
pub const SESSIONS: u8 = 0x39;
pub const TRUST: u8 = 0x64;
pub const RANDOM: u8 = 0x83;
pub const ALLOW: u8 = 0x84;
pub const TAG: u8 = 0x85;
pub const QUOTA: u8 = 0x86;
pub const SHRED: u8 = 0x87;
pub const BACKUP: u8 = 0x88;
pub const LABEL: u8 = 0x89;
pub const CLEARANCE: u8 = 0x8A;
pub const OWNER: u8 = 0x8D;
pub const AUDIT: u8 = 0x8B;
pub const ATTEST: u8 = 0x8C;
pub const ENROL: u8 = 0x33;
pub const REPIN: u8 = 0x34;
pub const SYS: u8 = 0x40;
pub const MEM: u8 = 0x41;
pub const UP: u8 = 0x42;
pub const TIME: u8 = 0x43;
pub const DISK: u8 = 0x44;
pub const LOG: u8 = 0x45;
pub const SYNC: u8 = 0x46;
pub const RESTART: u8 = 0x47;
pub const WIPE: u8 = 0x48;
pub const SAY: u8 = 0x49;
pub const SYSCALLS: u8 = 0x4A;
pub const OPEN: u8 = 0x50;
pub const SHUT: u8 = 0x51;
pub const WINS: u8 = 0x52;
pub const THEME: u8 = 0x53;
pub const A11Y: u8 = 0x54;
pub const LOCALE: u8 = 0x55;
pub const KEYBOARD: u8 = 0x56;
pub const KEYS: u8 = 0x57;
pub const VOLUME: u8 = 0x58;
pub const RUN: u8 = 0x60;
pub const TASKS: u8 = 0x61;
pub const END: u8 = 0x62;
pub const PROGS: u8 = 0x63;
pub const DEVICES: u8 = 0x70;
pub const DRIVES: u8 = 0x71;
pub const USB: u8 = 0x72;
pub const NET: u8 = 0x73;
pub const POWER: u8 = 0x74;
pub const PMSET: u8 = 0x7b;
pub const CPU: u8 = 0x75;
pub const CHECK: u8 = 0x76;
pub const EJECT: u8 = 0x77;
pub const GRANT: u8 = 0x78;
pub const DRIVERS: u8 = 0x79;
pub const USB4: u8 = 0x7a;
pub const PRINT: u8 = 0x7c;
pub const SERIAL: u8 = 0x7d;
pub const RECORD: u8 = 0x7e;
pub const DISPLAY: u8 = 0x7f;
pub const PACK: u8 = 0x80;
pub const UNPACK: u8 = 0x81;
pub const SUM: u8 = 0x82;
pub const INSTALL: u8 = 0x90;
pub const APPS_: u8 = 0x91;
pub const PERMIT: u8 = 0x92;
pub const REVOKE: u8 = 0x93;
pub const UNINSTALL: u8 = 0x94;
pub const SERVICES: u8 = 0x95;
pub const PKG: u8 = 0x96;
pub const POLICY_: u8 = 0x97;
pub const IPC: u8 = 0x98;
pub const DIAG: u8 = 0x9A;
pub const APPLOG: u8 = 0x9B;
pub const CONFIG: u8 = 0x99;
pub const CLOCK: u8 = 0x9C;

/// Sorted by `name` (checked by tests) for binary search.
pub const CALLS: &[CallDef] = &[
    CallDef { id: A11Y,    name: "a11y",    args: "[status|tree | reader on|off | text 100..200 | zoom 1..4 | smooth on|off | contrast on|off | motion reduce|full | repeat off|slow|normal|fast]", about: "accessibility: screen reader, text size, magnifier, high contrast, reduced motion", alias: "" },
    CallDef { id: ADD,     name: "add",     args: "<file> <text>",   about: "append a line of text to a file",         alias: "" },
    CallDef { id: ALLOW,   name: "allow",   args: "<path> <user> [read|write|none]", about: "let one person read or change a private file or folder", alias: "setfacl" },
    CallDef { id: APPLOG,  name: "applog",  args: "[line] <text> | show <app> [n] | list", about: "a program's own log in ~/Library/Logs: add a line, show the newest lines, list the logs", alias: "" },
    CallDef { id: APPS_, name: "apps", args: "", about: "installed app bundles, their permissions and your grants", alias: "" },
    CallDef { id: ATTEST,  name: "attest",  args: "[log | <nonce-hex> [to <file>]]", about: "measured boot: the TPM log, or a signed quote for a remote verifier", alias: "" },
    CallDef { id: AUDIT,   name: "audit",   args: "[<count> | verify]", about: "security events, each sealed to the one before (admin)", alias: "" },
    CallDef { id: AWAY,    name: "away",    args: "",                about: "lock the screen (sign in to return)",     alias: "xlock" },
    CallDef { id: BACKUP,  name: "backup",  args: "[to|now|list|show|restore|verify|every|off]", about: "hourly encrypted backups to another disk; browse and restore", alias: "tm" },
    CallDef { id: BECOME,  name: "become",  args: "<user> <pin>",    about: "switch to another account",               alias: "su" },
    CallDef { id: CALLS_,  name: "calls",   args: "[command]",       about: "list every call, or explain one",         alias: "help" },
    CallDef { id: CHECK,   name: "check",   args: "[repair | files [folder] | salvage <file>]", about: "verify every volume; repair fixes what it can (admin); files reads all files, which finds damaged ones; salvage makes one readable again, with zeros for what is lost", alias: "fsck" },
    CallDef { id: CLEARANCE, name: "clearance", args: "[<user> [<level>]]", about: "how far up the labels an account may read (admin sets)", alias: "" },
    CallDef { id: CLOCK,   name: "clock",   args: "[set <year-month-day> <hour:minute[:second]> | sync]", about: "what sets the clock, and when; set it by hand, or ask the server on the network now (admin)", alias: "timedatectl" },
    CallDef { id: CONFIG,  name: "config",  args: "[set hostname|locale|timezone|discoverable|network-time|time-server|update-server|auto-update|file-check|program-memory <value>] | zones [part of a name]", about: "the system's settings, kept by configd: host name, locale, time zone, whether others on the network may find the computer by its name (on, off); the time zones there are", alias: "" },
    CallDef { id: CPU,     name: "cpu",     args: "",                about: "processor model, features and cores",     alias: "lscpu" },
    CallDef { id: DEVICES, name: "devices", args: "[links|<slot>]",  about: "PCI devices, drivers and link inventory",  alias: "lspci" },
    CallDef { id: DIAG,    name: "diag",    args: "[to <file>]",     about: "diagnostic report: system, processes, devices, drivers, disks, services, recent crashes", alias: "" },
    CallDef { id: DISK,    name: "disk",    args: "[scrub|trim|upgrade]", about: "volume usage and AuraFS details; scrub overwrites free space, trim discards it, upgrade gives a disk from before the newest format, with checksums in every file (admin)", alias: "df" },
    CallDef { id: DISPLAY, name: "display", args: "[scale [auto|100..300] | mode <width>x<height> | mode auto|firmware | <output> extend|left|right|above|below [of <output>]|mirror|dark]", about: "screen size, outputs and modes; how large everything is drawn (yours alone); what each further monitor shows and where; the mode for the next start (admin)", alias: "xrandr" },
    CallDef { id: DRIVERS, name: "drivers", args: "",                about: "user-mode drivers, their devices and media", alias: "lsmod" },
    CallDef { id: DRIVES,  name: "drives",  args: "[health]",        about: "every disk: SATA, NVMe, IDE, USB; health shows SMART", alias: "lsblk" },
    CallDef { id: DROP,    name: "drop",    args: "<path> [all]",    about: "delete a file or an empty folder, or all in it", alias: "rm" },
    CallDef { id: DUP,     name: "dup",     args: "<from> <to>",     about: "duplicate a file",                        alias: "cp" },
    CallDef { id: EJECT,   name: "eject",   args: "<volume>",        about: "sync and detach a disk under /media",     alias: "umount" },
    CallDef { id: END,     name: "end",     args: "<pid>",           about: "stop a process you own",                  alias: "kill" },
    CallDef { id: ENROL,   name: "enrol",   args: "<user> <pin>",    about: "create a new account (admin only)",       alias: "useradd" },
    CallDef { id: GO,      name: "go",      args: "[folder]",        about: "change the current folder",               alias: "cd" },
    CallDef { id: GRANT,   name: "grant",   args: "<volume> everyone|admin|<user>", about: "admin: who may use a disk under /media", alias: "" },
    CallDef { id: HERE,    name: "here",    args: "",                about: "print the current folder",                alias: "pwd" },
    CallDef { id: INDEX,   name: "index",   args: "",                about: "rebuild the universal search index",      alias: "updatedb" },
    CallDef { id: INFO,    name: "info",    args: "<path>",          about: "sphere, owner, size, extents, times",     alias: "stat" },
    CallDef { id: INSTALL, name: "install", args: "<package.aap> [--system]", about: "install a signed app package as a bundle (for you, or --system as admin)", alias: "" },
    CallDef { id: IPC,     name: "ipc",     args: "[trace <pid>|off]", about: "IPC: channels, queued bytes against the budget, handles moved; trace one process's IPC to the log (admin)", alias: "" },
    CallDef { id: KEYBOARD, name: "keyboard", args: "[<layout>...|next]", about: "keyboard layouts: up to four, and the next of them (without: the list)", alias: "setxkbmap" },
    CallDef { id: KEYS,    name: "keys",    args: "[<action|app|path> <keys|default> | default]", about: "the desktop's shortcuts, and others of your own (Super+E files)", alias: "" },
    CallDef { id: LABEL,   name: "label",   args: "<path> [<level>|-]", about: "a file's sensitivity level: public, internal, confidential, secret (admin sets)", alias: "" },
    CallDef { id: LEAVE,   name: "leave",   args: "",                about: "sign out: your programs end, your files are locked", alias: "logout" },
    CallDef { id: LOCALE,  name: "locale",  args: "[en-US|en-GB|de-DE|fr-FR|ar-EG|he-IL]", about: "language, number, date and time formats", alias: "" },
    CallDef { id: LOCK,    name: "lock",    args: "",                about: "lock encrypted files (keys erased from memory)", alias: "" },
    CallDef { id: LOG,     name: "log",     args: "",                about: "kernel boot log",                         alias: "dmesg" },
    CallDef { id: LOOK,    name: "look",    args: "[folder]",        about: "list a folder (only what you may see)",   alias: "ls" },
    CallDef { id: ME,      name: "me",      args: "",                about: "who you are signed in as",                alias: "whoami" },
    CallDef { id: MEM,     name: "mem",     args: "",                about: "memory in use and available",             alias: "free" },
    CallDef { id: MOVE,    name: "move",    args: "<from> <to>",     about: "move or rename",                          alias: "mv" },
    CallDef { id: NEST,    name: "nest",    args: "<folder>",        about: "create a folder",                         alias: "mkdir" },
    CallDef { id: NET,     name: "net",     args: "[ping|dns|udp|get|serve|firewall|static|dhcp|diag ...]", about: "network (smoltcp): lease or static address, diagnostics, ping, DNS, UDP, HTTP GET, HTTP server for /public, firewall", alias: "ip" },
    CallDef { id: NEW,     name: "new",     args: "<file>",          about: "create an empty file",                    alias: "touch" },
    CallDef { id: OPEN,    name: "open",    args: "<app|path>",      about: "open an app, folder or document",         alias: "xdg-open" },
    CallDef { id: OWNER,   name: "owner",   args: "<path> [<user>]", about: "whose a file or folder is; the admin gives it to somebody", alias: "chown" },
    CallDef { id: PACK,    name: "pack",    args: "<file>",          about: "gzip-compress a file to <file>.gz",       alias: "gzip" },
    CallDef { id: PEOPLE,  name: "people",  args: "",                about: "list accounts",                           alias: "users" },
    CallDef { id: PERMIT, name: "permit", args: "<app> <permission|all>", about: "allow an app a permission it asked for", alias: "" },
    CallDef { id: PKG, name: "pkg", args: "<list|search|info|inspect|install|remove|check|update|rollback|history> [name|file] [--system]", about: "package manager: signed catalogs, dependencies, bundles, updates from a server, delta updates, rollback", alias: "" },
    CallDef { id: PMSET,   name: "pmset",   args: "[-g | sleepnow [s] | <setting> <value>]", about: "power daemon: state, hooks, assertions; idle sleep and other settings (admin)", alias: "" },
    CallDef { id: POLICY_, name: "policy", args: "<app> <allow|block|ask> <permission|all>", about: "admin: system-wide permission policy for an app", alias: "" },
    CallDef { id: POWER,   name: "power",   args: "[off|sleep [s]|schedule|status|wakes|check]", about: "power off (S5), sleep with RTC wake (S3), daily sleep schedule, what wakes the machine while it is idle, driver suspend/resume check", alias: "poweroff" },
    CallDef { id: PRINT,   name: "print",   args: "<file> [on <printer>|lpt] [copies <n>] [pages 1-3,5] [two-sided] [grey] [paper <size>] | status | printers | find | found | add|default|trust|remove|check <name> | cancel <job>", about: "print a file on a network printer or the parallel port", alias: "lp" },
    CallDef { id: PROGS,   name: "progs",   args: "",                about: "programs installed in /bin",              alias: "" },
    CallDef { id: PUT,     name: "put",     args: "<file> <text>",   about: "write text to a file (replaces it)",      alias: "" },
    CallDef { id: QUOTA,   name: "quota",   args: "[user [blocks|off]]", about: "disk blocks each person may use (admin sets)", alias: "edquota" },
    CallDef { id: RANDOM,  name: "random",  args: "[bytes]",         about: "random bytes from the kernel CSPRNG",     alias: "urandom" },
    CallDef { id: READ,    name: "read",    args: "<file>",          about: "print a file",                            alias: "cat" },
    CallDef { id: RECORD,  name: "record",  args: "<file.wav> [seconds]", about: "record from the microphone (1 to 60 s, default 5) into a WAV file", alias: "arecord" },
    CallDef { id: REPIN,   name: "repin",   args: "<old pin> <new pin>", about: "change your PIN (Argon2id; keys re-wrapped)", alias: "passwd" },
    CallDef { id: RESTART, name: "restart", args: "",                about: "sync disks and reboot",                   alias: "reboot" },
    CallDef { id: REVOKE, name: "revoke", args: "<app> <permission|all>", about: "take back a permission you gave an app", alias: "" },
    CallDef { id: RUN,     name: "run",     args: "<program>",       about: "start a user-mode program from /bin",     alias: "exec" },
    CallDef { id: SAY,     name: "say",     args: "<text>",          about: "print text",                              alias: "echo" },
    CallDef { id: SEAL,    name: "seal",    args: "<path>",          about: "make private (owner only)",               alias: "" },
    CallDef { id: SEEK,    name: "seek",    args: "<query>",         about: "universal search: your files + public",   alias: "find" },
    CallDef { id: SERIAL,  name: "serial",  args: "[status | send <text> | read | test]", about: "second serial port (COM2): send, receive, loopback self-test (admin)", alias: "" },
    CallDef { id: SERVICES, name: "services", args: "[status <unit> | start|stop|restart <unit> | reload]", about: "system services and their state; `status` shows a unit's starts, health, limits and last exits; admin: control initd's units", alias: "" },
    CallDef { id: SESSIONS, name: "sessions", args: "[end <user>]",  about: "who is signed in, and whose session runs in the background; end one (admin)", alias: "loginctl" },
    CallDef { id: SHARE,   name: "share",   args: "<path>",          about: "make public (everyone may read)",         alias: "" },
    CallDef { id: SHRED,   name: "shred",   args: "<file>",          about: "delete a file and overwrite the blocks it held", alias: "" },
    CallDef { id: SHUT,    name: "shut",    args: "<app>",           about: "close an app window",                     alias: "xkill" },
    CallDef { id: SUM,     name: "sum",     args: "<file>",          about: "SHA-256 digest of a file",                alias: "sha256sum" },
    CallDef { id: SYNC,    name: "sync",    args: "[drop]",          about: "flush the volume to disk (drop: then empty the block cache; admin)", alias: "" },
    CallDef { id: SYS,     name: "sys",     args: "",                about: "kernel, CPU, display and disk",           alias: "uname" },
    CallDef { id: SYSCALLS, name: "syscalls", args: "[class]",        about: "kernel system-call table: numbers, arguments, errors", alias: "" },
    CallDef { id: TAG,     name: "tag",     args: "<path> [name [value|-]]", about: "extended attributes: list, read, set or remove (-)", alias: "xattr" },
    CallDef { id: TASKS,   name: "tasks",   args: "[io]",            about: "running processes, or the bytes each moved", alias: "ps" },
    CallDef { id: THEME,   name: "theme",   args: "[light|dark | wallpaper <name|file> | accent <name|auto> | effects <name> on|off]", about: "how the desktop looks: light or dark, wallpaper, accent; shadows, blur, animations", alias: "appearance" },
    CallDef { id: TIME,    name: "time",    args: "",                about: "local date and time",                     alias: "date" },
    CallDef { id: TREE,    name: "tree",    args: "[folder]",        about: "folder tree",                             alias: "" },
    CallDef { id: TRUST,   name: "trust",   args: "[program]",       about: "check Ed25519 program signatures",        alias: "codesign" },
    CallDef { id: UNINSTALL, name: "uninstall", args: "<app>", about: "remove an installed app bundle and its grants", alias: "" },
    CallDef { id: UNLOCK,  name: "unlock",  args: "<pin>",           about: "unlock your encrypted files (Argon2id)",  alias: "login" },
    CallDef { id: UNPACK,  name: "unpack",  args: "<file.gz> [to]",  about: "expand a gzip file (CRC-32 checked)",     alias: "gunzip" },
    CallDef { id: UP,      name: "up",      args: "",                about: "time since boot",                         alias: "uptime" },
    CallDef { id: USB,     name: "usb",     args: "",                about: "USB controllers and attached devices",    alias: "lsusb" },
    CallDef { id: USB4,    name: "usb4",    args: "[status | authorize <PCI slot> <router UUID>]", about: "USB4 PCIe tunnel authorization", alias: "" },
    CallDef { id: VAULT,   name: "vault",   args: "[rotate <pin>]",  about: "encryption at rest, keys and escrow; rotate replaces your file key", alias: "fscrypt" },
    CallDef { id: VOLUME,  name: "volume",  args: "[0..100 | up | down | mute | unmute]", about: "how loud it is; what is chosen is kept for you", alias: "" },
    CallDef { id: VOLUMES, name: "volumes", args: "[unlock|lock|encrypt|keys|rekey|erase ...]", about: "every mounted file system: AuraFS, /media and encrypted disks", alias: "mount" },
    CallDef { id: WINS,    name: "wins",    args: "[reopen on|off]", about: "list open windows; open them again at sign-in", alias: "wmctrl" },
    CallDef { id: WIPE,    name: "wipe",    args: "",                about: "clear the terminal",                      alias: "clear" },
];

/// Sorted alias table: (alias, call number).
pub const ALIASES: &[(&str, u8)] = &[
    ("appearance", THEME), ("arecord", RECORD), ("cat", READ), ("cd", GO), ("chown", OWNER), ("clear", WIPE), ("codesign", TRUST), ("cp", DUP), ("date", TIME), ("df", DISK), ("dmesg", LOG),
    ("echo", SAY), ("edquota", QUOTA), ("exec", RUN), ("find", SEEK), ("free", MEM), ("fsck", CHECK), ("fscrypt", VAULT), ("gunzip", UNPACK), ("gzip", PACK),
    ("help", CALLS_), ("ip", NET), ("kill", END), ("login", UNLOCK), ("loginctl", SESSIONS), ("logout", LEAVE), ("lp", PRINT), ("ls", LOOK), ("lsblk", DRIVES), ("lscpu", CPU), ("lsmod", DRIVERS), ("lspci", DEVICES),
    ("lsusb", USB), ("mkdir", NEST), ("mount", VOLUMES), ("mv", MOVE), ("passwd", REPIN), ("poweroff", POWER), ("ps", TASKS), ("pwd", HERE), ("reboot", RESTART),
    ("rm", DROP), ("setfacl", ALLOW), ("setxkbmap", KEYBOARD), ("sha256sum", SUM), ("stat", INFO), ("su", BECOME), ("timedatectl", CLOCK), ("tm", BACKUP), ("touch", NEW), ("umount", EJECT), ("uname", SYS), ("updatedb", INDEX), ("uptime", UP),
    ("urandom", RANDOM), ("useradd", ENROL), ("users", PEOPLE), ("whoami", ME), ("wmctrl", WINS), ("xattr", TAG), ("xdg-open", OPEN), ("xkill", SHUT), ("xlock", AWAY), ("xrandr", DISPLAY),
];

/// Calls that drive the graphical desktop (windows, appearance, lock). The
/// Terminal handles text commands; the desktop owns these.
pub const fn graphical(id: u8) -> bool { matches!(id, OPEN | SHUT | THEME | KEYS | AWAY | LEAVE | A11Y) }

/// Where a graphical call is done on the desktop.
pub fn desktop_hint(id: u8) -> &'static str {
    match id {
        OPEN => "windows open from the desktop: use the shelf, Find or Files",
        SHUT => "close windows with their controls, or end a task in Task Manager",
        THEME => "appearance is set in Settings, under Appearance",
        KEYS => "keys are listed and changed under Help, Keyboard Shortcuts",
        LEAVE => "sign out from the Go menu on the bar",
        A11Y => "accessibility is set in Settings, under Accessibility",
        _ => "lock the screen from the bar menu or press Super+L",
    }
}

/// Resolves a typed command word to its call number.
pub fn resolve(word: &str) -> Option<u8> {
    if let Ok(i) = CALLS.binary_search_by(|c| c.name.cmp(word)) { return Some(CALLS[i].id); }
    if let Ok(i) = ALIASES.binary_search_by(|a| a.0.cmp(word)) { return Some(ALIASES[i].1); }
    // Hex call numbers are accepted directly, e.g. `0x10` == `look`.
    let h = word.strip_prefix("0x")?;
    let id = u8::from_str_radix(h, 16).ok()?;
    def(id).map(|d| d.id)
}

pub fn def(id: u8) -> Option<&'static CallDef> { CALLS.iter().find(|c| c.id == id) }

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    #[test]
    fn tables_sorted_and_unique() {
        for w in CALLS.windows(2) { assert!(w[0].name < w[1].name, "{} !< {}", w[0].name, w[1].name); }
        for w in ALIASES.windows(2) { assert!(w[0].0 < w[1].0, "{} !< {}", w[0].0, w[1].0); }
        let mut ids: std::vec::Vec<u8> = CALLS.iter().map(|c| c.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), CALLS.len(), "duplicate call numbers");
        for (a, id) in ALIASES { assert_eq!(def(*id).unwrap().alias, *a); assert!(CALLS.binary_search_by(|c| c.name.cmp(a)).is_err()); }
        for c in CALLS { if !c.alias.is_empty() { assert_eq!(resolve(c.alias), Some(c.id)); } }
    }
    #[test]
    fn resolve_words_aliases_and_numbers() {
        assert_eq!(resolve("look"), Some(LOOK));
        assert_eq!(resolve("ls"), Some(LOOK));
        assert_eq!(resolve("0x10"), Some(LOOK));
        assert_eq!(resolve("0x5f"), None);
        assert_eq!(resolve("bogus"), None);
    }
}
