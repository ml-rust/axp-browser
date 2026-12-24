//! Route navigation stack, overlay restoration, and per-profile space memory.

use std::collections::HashMap;

/// Active shell context identifying the current profile, space, and optional tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// Active profile identifier.
    pub profile_id: String,
    /// Active workspace (space) identifier within the profile.
    pub space_id: String,
    /// Active tab identifier inside the space, if any.
    pub tab_id: Option<u64>,
}

/// Shell route navigation history, transient overlay target, and profile-space memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteNavState {
    /// Currently displayed route identifier (e.g. `"home"`, `"split"`, `"settings"`).
    pub current: String,
    /// Underlying non-overlay route restored when an overlay is dismissed.
    pub under: String,
    /// History stack of previously visited routes for Back navigation.
    pub back_stack: Vec<String>,
    /// History stack of routes popped by Back navigation for Forward navigation.
    pub forward_stack: Vec<String>,
    /// Most recently active workspace identifier remembered per profile ID.
    pub last_space_by_profile: HashMap<String, String>,
}

impl Default for RouteNavState {
    fn default() -> Self {
        Self {
            current: "home".to_owned(),
            under: "home".to_owned(),
            back_stack: Vec::new(),
            forward_stack: Vec::new(),
            last_space_by_profile: HashMap::new(),
        }
    }
}

impl RouteNavState {
    /// Navigate to `route_id`.
    ///
    /// When `save_history` is `true`, the previous route is pushed onto `back_stack`
    /// (unless unchanged), `forward_stack` is cleared, and `under` updates to `route_id`.
    /// When `save_history` is `false`, `route_id` opens as an overlay while `under`
    /// remains the underlying route for [`Self::dismiss_overlay`].
    pub fn navigate(&mut self, route_id: &str, save_history: bool) {
        if self.current == route_id {
            if save_history {
                self.under = route_id.to_owned();
            }
            return;
        }
        if save_history {
            let prev = std::mem::replace(&mut self.current, route_id.to_owned());
            self.back_stack.push(prev);
            self.forward_stack.clear();
            self.under = route_id.to_owned();
        } else {
            self.current = route_id.to_owned();
        }
    }

    /// Pop the previous route from `back_stack`, pushing `current` onto `forward_stack`.
    ///
    /// Returns the newly active route identifier, or `None` if `back_stack` is empty.
    pub fn go_back(&mut self) -> Option<String> {
        let target = self.back_stack.pop()?;
        let prev = std::mem::replace(&mut self.current, target.clone());
        self.forward_stack.push(prev);
        self.under = target.clone();
        Some(target)
    }

    /// Pop the next route from `forward_stack`, pushing `current` onto `back_stack`.
    ///
    /// Returns the newly active route identifier, or `None` if `forward_stack` is empty.
    pub fn go_forward(&mut self) -> Option<String> {
        let target = self.forward_stack.pop()?;
        let prev = std::mem::replace(&mut self.current, target.clone());
        self.back_stack.push(prev);
        self.under = target.clone();
        Some(target)
    }

    /// Dismiss any active overlay route by restoring `current` to `under`.
    ///
    /// Returns the restored route identifier.
    pub fn dismiss_overlay(&mut self) -> String {
        self.current = self.under.clone();
        self.current.clone()
    }

    /// Record the most recently active space identifier for `profile`.
    pub fn record_profile_space(&mut self, profile: &str, space: &str) {
        self.last_space_by_profile
            .insert(profile.to_owned(), space.to_owned());
    }

    /// Look up the last recorded space identifier for `profile`.
    #[must_use]
    pub fn last_space_for(&self, profile: &str) -> Option<&str> {
        self.last_space_by_profile.get(profile).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigate_back_and_forward_manage_stacks() {
        let mut nav = RouteNavState::default();
        assert_eq!(nav.current, "home");
        assert_eq!(nav.under, "home");

        nav.navigate("split", true);
        nav.navigate("settings", true);
        assert_eq!(nav.current, "settings");
        assert_eq!(nav.under, "settings");
        assert_eq!(nav.back_stack, vec!["home", "split"]);
        assert!(nav.forward_stack.is_empty());

        assert_eq!(nav.go_back().as_deref(), Some("split"));
        assert_eq!(nav.current, "split");
        assert_eq!(nav.under, "split");
        assert_eq!(nav.forward_stack, vec!["settings"]);

        assert_eq!(nav.go_forward().as_deref(), Some("settings"));
        assert_eq!(nav.current, "settings");
        assert_eq!(nav.back_stack, vec!["home", "split"]);
        assert!(nav.forward_stack.is_empty());

        // Navigating to a new route clears forward history.
        assert_eq!(nav.go_back().as_deref(), Some("split"));
        nav.navigate("bookmarks", true);
        assert!(nav.forward_stack.is_empty());
        assert_eq!(nav.go_forward(), None);
    }

    #[test]
    fn navigate_same_route_is_noop_for_history() {
        let mut nav = RouteNavState::default();
        nav.navigate("home", true);
        assert!(nav.back_stack.is_empty());
        assert!(nav.forward_stack.is_empty());
    }

    #[test]
    fn overlay_dismiss_restores_under_without_polluting_history() {
        let mut nav = RouteNavState::default();
        nav.navigate("split", true);
        nav.navigate("command_palette", false);
        assert_eq!(nav.current, "command_palette");
        assert_eq!(nav.under, "split");
        assert_eq!(nav.back_stack, vec!["home"]);

        assert_eq!(nav.dismiss_overlay(), "split");
        assert_eq!(nav.current, "split");
        assert_eq!(nav.under, "split");
        assert_eq!(nav.back_stack, vec!["home"]);
    }

    #[test]
    fn remembers_last_space_per_profile() {
        let mut nav = RouteNavState::default();
        assert_eq!(nav.last_space_for("default"), None);

        nav.record_profile_space("default", "main");
        nav.record_profile_space("work", "eng");
        assert_eq!(nav.last_space_for("default"), Some("main"));
        assert_eq!(nav.last_space_for("work"), Some("eng"));

        nav.record_profile_space("work", "research");
        assert_eq!(nav.last_space_for("work"), Some("research"));
    }
}
