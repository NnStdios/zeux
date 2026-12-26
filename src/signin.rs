//! The add-account dialog's sign-in: which account it is, and giving it up. One at a time; one
//! that was given up may take a moment to stop, while the next is already on.

use std::collections::HashSet;

#[derive(Default)]
pub struct SignIn {
    /// One is going on: this platform's.
    on: Option<String>,
    /// Its account, once the core said it (`Event::LoginStarted`).
    account: String,
    /// It was given up before that: it's stopped as soon as it's known.
    given_up: bool,
    /// Given up, and not gone yet.
    stopping: HashSet<String>,
    /// Why a sign-in failed, while it may have been one of `stopping`: a failure doesn't say
    /// which account's it is, but the account goes right after it.
    why: Option<String>,
}

fn is_of(account: &str, protocol: &str) -> bool {
    account.split('/').next() == Some(protocol)
}

impl SignIn {
    pub fn begin(&mut self, protocol: &str) {
        self.on = Some(protocol.into());
        self.account.clear();
        self.given_up = false;
        self.why = None;
    }

    /// It has an account. True: it was given up, so that account is to be signed out.
    pub fn started(&mut self, account: &str) -> bool {
        if std::mem::take(&mut self.given_up) {
            self.stopping.insert(account.into());
            return true;
        }
        self.account = account.into();
        false
    }

    /// The user gives it up. The account to sign out, if it has one already.
    pub fn give_up(&mut self) -> Option<String> {
        self.on.take()?;
        let account = std::mem::take(&mut self.account);
        if account.is_empty() {
            self.given_up = true;
            return None;
        }
        self.stopping.insert(account.clone());
        Some(account)
    }

    /// What this account says isn't for the user any more.
    pub fn is_given_up(&self, account: &str) -> bool {
        self.stopping.contains(account)
    }

    /// It's signed in.
    pub fn done(&mut self) {
        self.on = None;
        self.account.clear();
    }

    /// A sign-in to a platform failed. What to tell the user, if it's surely theirs.
    pub fn failed(&mut self, protocol: &str, error: String) -> Option<String> {
        if self.on.as_deref() != Some(protocol) {
            // (it never got an account)
            self.given_up = false;
            return None;
        }
        if !self.account.is_empty() && self.stopping.iter().any(|a| is_of(a, protocol)) {
            self.why = Some(error);
            return None;
        }
        self.done();
        Some(error)
    }

    /// An account is gone. What to tell the user, if it's the one signing in.
    pub fn gone(&mut self, account: &str) -> Option<String> {
        self.stopping.remove(account);
        if self.on.is_none() || self.account != account {
            return None;
        }
        self.done();
        Some(self.why.take().unwrap_or_else(|| "the sign-in stopped".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_that_goes_through_or_fails() {
        let mut s = SignIn::default();
        s.begin("irc");
        assert!(!s.started("irc/a"));
        s.done();
        // signed in: closing the dialog leaves the account alone
        assert_eq!(s.give_up(), None);
        assert!(!s.started("irc/b"));
        s.begin("irc");
        s.started("irc/c");
        assert_eq!(s.failed("irc", "no".into()), Some("no".into()));
        assert_eq!(s.gone("irc/c"), None);
        // the platform is off: there never was an account
        s.begin("irc");
        assert_eq!(s.failed("irc", "off".into()), Some("off".into()));
    }

    #[test]
    fn given_up() {
        let mut s = SignIn::default();
        s.begin("irc");
        s.started("irc/a");
        assert_eq!(s.give_up().as_deref(), Some("irc/a"));
        assert!(s.is_given_up("irc/a"));
        // its own "cancelled" isn't told
        assert_eq!(s.failed("irc", "cancelled".into()), None);
        assert_eq!(s.gone("irc/a"), None);
        assert!(!s.is_given_up("irc/a"));
        // before its account is known
        s.begin("irc");
        assert_eq!(s.give_up(), None);
        assert!(s.started("irc/b") && s.is_given_up("irc/b"));
        // the next one isn't given up with it
        s.begin("irc");
        assert!(!s.started("irc/c"));
    }

    #[test]
    fn the_next_one_while_the_last_still_stops() {
        let mut s = SignIn::default();
        s.begin("matrix");
        s.started("matrix/a");
        s.give_up();
        s.begin("matrix");
        s.started("matrix/b");
        // whose failure it is shows once an account goes
        assert_eq!(s.failed("matrix", "wrong password".into()), None);
        assert_eq!(s.gone("matrix/b"), Some("wrong password".into()));
        s.begin("matrix");
        s.started("matrix/c");
        assert_eq!(s.failed("matrix", "no such server".into()), None);
        assert_eq!(s.gone("matrix/a"), None);
        assert_eq!(s.failed("matrix", "wrong password".into()), Some("wrong password".into()));
        // another platform's doesn't touch it
        s.begin("irc");
        s.started("irc/a");
        assert_eq!(s.failed("matrix", "no".into()), None);
        assert_eq!(s.give_up().as_deref(), Some("irc/a"));
    }
}
