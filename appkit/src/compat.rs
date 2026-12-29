//! Which system services an SDK app may use, by the kernel's ABI minor version (`SYS_CONSOLE_ABI`). An app
//! asks [`Features::for_abi`] once and degrades instead of failing: on an older system the clipboard,
//! notifications and appearance are simply absent.

/// The oldest ABI an SDK app runs on: app windows (`CALL_SURFACE`) came with 1.15.
pub const MIN_ABI: u32 = 15;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Features {
    /// Windows with keys, clicks and a close notice (1.15).
    pub windows: bool,
    /// Network connections (`CALL_NET_OPEN`, 1.16).
    pub network: bool,
    /// The surface contract: generations, strides, resize, presentation notices (1.21).
    pub surface_contract: bool,
    /// Pointer press, release and drag, focus notices, clipboard, notifications, appearance, sound (1.22).
    pub services: bool,
    /// Files dropped on the window, with one read of each (1.23).
    pub drop: bool,
    /// Telling the screen reader what is in the window; Shift and the paging keys (1.30).
    pub access: bool,
    /// Windows the person can make larger and smaller, and new titles for them (1.31).
    pub sizes: bool,
    /// Text dragged out of the window and into it (1.34).
    pub text_drag: bool,
    /// The app's menus on the bar at the top of the screen (1.35).
    pub menus: bool,
    /// The system's print sheet for a file (1.36).
    pub print: bool,
    /// Sound of the app's own (1.38).
    pub sound: bool,
    /// Notifications with buttons (1.39).
    pub notices: bool,
    /// PDF documents, read and drawn by the system (1.40).
    pub pdf: bool,
    /// Saying which file shows in a window, so that it can be opened again (1.42).
    pub document: bool,
    /// Windows with a pixel for every one of a screen with small ones (1.45).
    pub fine: bool,
}

impl Features {
    pub fn for_abi(minor: u32) -> Features {
        Features { windows: minor >= MIN_ABI, network: minor >= 16, surface_contract: minor >= 21, services: minor >= 22, drop: minor >= 23, access: minor >= 30, sizes: minor >= 31, text_drag: minor >= 34, menus: minor >= 35, print: minor >= 36, sound: minor >= 38, notices: minor >= 39, pdf: minor >= 40, document: minor >= 42, fine: minor >= 45 }
    }
    /// Whether an SDK app can run at all.
    pub fn runnable(&self) -> bool { self.windows }
    /// One line for an app's log or About box.
    pub fn describe(&self) -> &'static str {
        match (self.windows, self.surface_contract, self.services) {
            (false, _, _) => "no app windows on this system",
            (true, false, _) => "windows only (no resize, clipboard or notifications)",
            (true, true, false) => "windows and resize (no clipboard or notifications)",
            (true, true, true) => "every SDK 1.0 service",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn features_follow_the_abi() {
        assert!(!Features::for_abi(14).runnable());
        let f = Features::for_abi(15);
        assert!(f.windows && !f.network && !f.services);
        assert_eq!(Features::for_abi(21).describe(), "windows and resize (no clipboard or notifications)");
        let f = Features::for_abi(22);
        assert!(f.windows && f.network && f.surface_contract && f.services && !f.drop);
        let f = Features::for_abi(23);
        assert!(f.services && f.drop && !f.access);
        let f = Features::for_abi(30);
        assert!(f.drop && f.access && !f.sizes);
        let f = Features::for_abi(31);
        assert!(f.access && f.sizes && !f.text_drag);
        let f = Features::for_abi(34);
        assert!(f.sizes && f.text_drag && !f.menus);
        let f = Features::for_abi(35);
        assert!(f.text_drag && f.menus && !f.print);
        let f = Features::for_abi(36);
        assert!(f.menus && f.print && !f.sound);
        let f = Features::for_abi(38);
        assert!(f.print && f.sound && !f.notices);
        let f = Features::for_abi(39);
        assert!(f.sound && f.notices && !f.pdf);
        let f = Features::for_abi(40);
        assert!(f.notices && f.pdf);
        assert_eq!(Features::for_abi(41), f, "later systems keep every service");
    }
}
