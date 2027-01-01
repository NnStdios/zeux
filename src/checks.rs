//! What the accounts' encryption has to ask the user: to set it up, to keep a recovery key, or to
//! compare emojis with somebody. Several may be under way at once, of one account or of several (both
//! sides of a check, when both accounts are in this Zeux). The account dialog shows one of them,
//! and the others in a list; none replaces another.

use zeux_core::E2eeStep;

/// One of them, as far as it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub account: String,
    /// The check's id, which both sides have; "": the account's own business.
    pub check: String,
    /// Who is verified, by name; "": another session of the account.
    pub with: String,
    /// As `AppState.e2ee-step`.
    pub step: &'static str,
    pub text: String,
    pub emojis: Vec<String>,
}

impl Item {
    fn is(&self, account: &str, check: &str) -> bool {
        self.account == account && self.check == check
    }

    /// It needs the user, and is lost if they don't see it.
    fn wants(&self) -> bool {
        matches!(self.step, "incoming" | "sas" | "key")
    }

    fn offers(&self) -> bool {
        matches!(self.step, "setup" | "verify")
    }

    fn over(&self) -> bool {
        matches!(self.step, "done" | "error")
    }
}

/// What to do after something came.
#[derive(Debug, PartialEq)]
pub enum Now {
    Nothing,
    /// The dialog shows what's to be shown, and opens if it's closed.
    Show,
    /// Something ended that isn't on screen.
    Say(String),
}

/// A check an answer goes to: its account and its id.
pub type Of = (String, String);

#[derive(Default)]
pub struct Checks {
    all: Vec<Item>,
    /// The dialog's account, and which of its checks.
    at: Of,
}

impl Checks {
    fn find(&self, account: &str, check: &str) -> Option<&Item> {
        self.all.iter().find(|i| i.is(account, check))
    }

    fn drop(&mut self, account: &str, check: &str) {
        self.all.retain(|i| !i.is(account, check));
    }

    /// What the dialog shows; `idle` if the account wants nothing.
    pub fn now(&self) -> Item {
        self.find(&self.at.0, &self.at.1).cloned().unwrap_or_else(|| Item { account: self.at.0.clone(), step: "idle", ..Default::default() })
    }

    /// The others that aren't over, in the order they came.
    pub fn others(&self) -> Vec<&Item> {
        self.all.iter().filter(|i| !i.is(&self.at.0, &self.at.1) && !i.over()).collect()
    }

    /// The other side of the check on screen, if that account is in this Zeux too.
    pub fn twin(&self) -> Option<&Item> {
        self.all.iter().find(|i| !i.check.is_empty() && i.check == self.at.1 && i.account != self.at.0)
    }

    /// The other side shows emojis too: whether they are the same.
    pub fn twin_same(&self) -> Option<bool> {
        self.twin().filter(|t| t.step == "sas").map(|t| t.emojis == self.now().emojis)
    }

    /// Something came from an account. `open`: the dialog is.
    pub fn came(&mut self, account: &str, check: &str, with: &str, step: E2eeStep, open: bool) -> Now {
        let (step, text, emojis) = match step {
            E2eeStep::Status => return Now::Nothing,
            E2eeStep::Idle => ("idle", String::new(), vec![]),
            E2eeStep::Setup => ("setup", String::new(), vec![]),
            E2eeStep::Verify => ("verify", String::new(), vec![]),
            E2eeStep::Key(k) => ("key", k, vec![]),
            E2eeStep::Incoming(t) => ("incoming", t, vec![]),
            E2eeStep::Waiting(t) => ("waiting", t, vec![]),
            E2eeStep::Sas(e) => ("sas", String::new(), e),
            E2eeStep::Done(t) => ("done", t, vec![]),
            E2eeStep::Error(t) => ("error", t, vec![]),
        };
        // a check the user asked for begins: it's what the account was waiting for
        if !check.is_empty() && matches!(step, "waiting" | "sas") && self.find(account, "").is_some_and(|i| i.step == "waiting") {
            self.drop(account, "");
            if self.at == (account.to_string(), String::new()) {
                self.at.1 = check.to_string();
            }
        }
        let here = open && self.at.0 == account && self.at.1 == check;
        let was = self.find(account, check).map(|i| i.step);
        if step == "idle" {
            self.drop(account, check);
            if here {
                self.next();
            }
            return if open { Now::Show } else { Now::Nothing };
        }
        let mut new = Item { account: account.into(), check: check.into(), with: with.into(), step, text, emojis };
        if new.over() && !here {
            self.drop(account, check);
            // (one the user gave up is told of by nobody)
            return if check.is_empty() || was.is_some() { Now::Say(new.text) } else { Now::Nothing };
        }
        if step == "waiting" && was == Some("confirmed") {
            new.step = "confirmed";
        }
        let (wants, offers) = (new.wants(), new.offers());
        match self.all.iter_mut().find(|i| i.is(account, check)) {
            Some(i) => *i = new,
            None => self.all.push(new),
        }
        if !open && !wants && !offers {
            return Now::Nothing;
        }
        // what the user is at isn't taken from under them
        let free = match self.now().step {
            "idle" => wants || offers,
            "waiting" | "confirmed" => wants,
            _ => false,
        };
        if !here && (!open || free) {
            self.at = (account.into(), check.into());
        }
        Now::Show
    }

    /// The account itself is at this now, as the user asked.
    pub fn put(&mut self, account: &str, step: &'static str, text: &str, with: &str) {
        self.drop(account, "");
        self.all.push(Item { account: account.into(), with: with.into(), step, text: text.into(), ..Default::default() });
        self.at = (account.into(), String::new());
    }

    /// The dialog opens for an account: with what that has to ask, if anything.
    pub fn open(&mut self, account: &str) {
        let of = |f: fn(&Item) -> bool| self.all.iter().find(|i| i.account == account && f(i)).map(|i| i.check.clone());
        let check = of(Item::wants).or_else(|| of(|i| !i.over())).unwrap_or_default();
        self.at = (account.into(), check);
    }

    /// One of the list was picked.
    pub fn pick(&mut self, account: &str, check: &str) {
        if self.find(account, check).is_some() {
            self.at = (account.into(), check.into());
        }
    }

    /// The one on screen is over or waits: on to one that needs the user, first the other side of
    /// the same check. Else the account stays, with what it has under way.
    fn next(&mut self) -> bool {
        let same = |i: &&Item| !i.check.is_empty() && i.check == self.at.1;
        let found = self.all.iter().filter(|i| i.wants()).find(same).or_else(|| self.all.iter().find(|i| i.wants()));
        if let Some(i) = found {
            self.at = (i.account.clone(), i.check.clone());
            return true;
        }
        if self.find(&self.at.0, &self.at.1).is_none() {
            self.open(&self.at.0.clone());
        }
        false
    }

    /// The user is done with what is on screen ("OK", "Later").
    pub fn seen(&mut self) {
        let (account, check) = self.at.clone();
        self.drop(&account, &check);
        self.next();
    }

    /// The emojis are the same. Who that is to be told to: the other side too, if it's here and
    /// shows the same.
    pub fn confirm(&mut self) -> Vec<Of> {
        let now = self.now();
        if now.step != "sas" {
            return vec![];
        }
        let both = self.twin_same() == Some(true);
        let mut to = vec![];
        for i in self.all.iter_mut().filter(|i| i.check == now.check && (i.account == now.account || both)) {
            i.step = "confirmed";
            i.text = format!("Waiting for {} to confirm…", if i.with.is_empty() { "the other session" } else { i.with.as_str() });
            to.push((i.account.clone(), i.check.clone()));
        }
        self.next();
        to
    }

    /// The check on screen is given up, on both sides if both are here. Who that is to be told to.
    pub fn cancel(&mut self) -> Vec<Of> {
        let (account, check) = self.at.clone();
        let gone = |i: &Item| i.is(&account, &check) || (!check.is_empty() && i.check == check);
        let to = self.all.iter().filter(|i| gone(i) && !i.check.is_empty()).map(|i| (i.account.clone(), i.check.clone())).collect();
        self.all.retain(|i| !gone(i));
        self.next();
        to
    }

    /// The dialog is closed. A check nobody looks at any longer ends on the other side too, unless
    /// the user's part is done. `true`: another one needs them, so it stays open for that.
    pub fn close(&mut self) -> (Vec<Of>, bool) {
        let (now, check) = (self.now(), self.at.1.clone());
        let to = match now.step {
            "incoming" | "waiting" | "sas" if !check.is_empty() => self.cancel(),
            "confirmed" => vec![],
            _ => {
                self.drop(&now.account, &check);
                vec![]
            }
        };
        self.all.retain(|i| !i.offers());
        (to, self.next())
    }

    /// The account was removed.
    pub fn forget(&mut self, account: &str) {
        self.all.retain(|i| i.account != account);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sas() -> E2eeStep {
        E2eeStep::Sas(vec!["🐶 Dog".into(), "🚀 Rocket".into()])
    }

    fn at(c: &Checks) -> (String, &'static str) {
        let i = c.now();
        (i.account, i.step)
    }

    fn of(a: &str, check: &str) -> Of {
        (a.into(), check.into())
    }

    #[test]
    fn both_sides_in_one_zeux() {
        let mut c = Checks::default();
        c.put("ana", "waiting", "Asking @bo…", "Bo");
        assert_eq!(c.came("ana", "1", "Bo", E2eeStep::Waiting("Waiting for Bo…".into()), true), Now::Show);
        assert_eq!((at(&c), c.others().len()), (("ana".into(), "waiting"), 0));
        // he is asked: that's what needs an answer now
        c.came("bo", "1", "Ana", E2eeStep::Incoming("Ana wants to verify".into()), true);
        assert_eq!((at(&c), c.others().len()), (("bo".into(), "incoming"), 1));
        c.came("bo", "1", "Ana", E2eeStep::Waiting("Waiting for Ana…".into()), true);
        c.came("ana", "1", "Bo", sas(), true);
        assert_eq!((at(&c), c.twin_same()), (("ana".into(), "sas"), None));
        // his come while hers are on screen: they stay, and one yes is for both
        c.came("bo", "1", "Ana", sas(), true);
        assert_eq!((at(&c), c.twin_same()), (("ana".into(), "sas"), Some(true)));
        assert_eq!(c.confirm(), [of("ana", "1"), of("bo", "1")]);
        c.came("ana", "1", "Bo", E2eeStep::Waiting("Waiting for Bo to confirm…".into()), true);
        assert_eq!(at(&c), ("ana".into(), "confirmed"));
        assert_eq!(c.came("bo", "1", "Ana", E2eeStep::Done("Ana is verified".into()), true), Now::Say("Ana is verified".into()));
        assert_eq!(c.came("ana", "1", "Bo", E2eeStep::Done("Bo is verified".into()), true), Now::Show);
        assert_eq!(at(&c), ("ana".into(), "done"));
        c.seen();
        assert_eq!((at(&c), c.all.len()), (("ana".into(), "idle"), 0));
    }

    #[test]
    fn the_other_side_comes_later_or_differs() {
        let mut c = Checks::default();
        c.came("ana", "1", "Bo", sas(), false);
        assert_eq!(c.confirm(), [of("ana", "1")]);
        c.came("bo", "1", "Ana", E2eeStep::Sas(vec!["🐱 Cat".into()]), true);
        assert_eq!(at(&c), ("bo".into(), "sas"));
        let mut c = Checks::default();
        c.came("ana", "1", "Bo", sas(), false);
        c.came("bo", "1", "Ana", E2eeStep::Sas(vec!["🐱 Cat".into()]), true);
        assert_eq!((c.twin_same(), c.confirm()), (Some(false), vec![of("ana", "1")]));
        assert_eq!(at(&c), ("bo".into(), "sas"));
    }

    #[test]
    fn several_at_once() {
        let mut c = Checks::default();
        // a closed dialog opens for what needs the user, and only for that
        assert_eq!(c.came("ana", "9", "Cy", E2eeStep::Waiting("…".into()), false), Now::Nothing);
        assert_eq!(c.came("ana", "1", "Bo", E2eeStep::Incoming("Bo".into()), false), Now::Show);
        // others wait in the list, also a key that is shown once
        c.came("ana", "2", "Dee", E2eeStep::Incoming("Dee".into()), true);
        c.came("eve", "", "", E2eeStep::Key("EsT".into()), true);
        assert_eq!((c.now().with.as_str(), c.others().len()), ("Bo", 3));
        c.pick("ana", "2");
        assert_eq!(c.now().with, "Dee");
        // given up: the next
        assert_eq!(c.cancel(), [of("ana", "2")]);
        assert_eq!(c.now().with, "Bo");
        // (what its end says is no news)
        assert_eq!(c.came("ana", "2", "Dee", E2eeStep::Error("Cancelled".into()), true), Now::Nothing);
        // closing one leaves the dialog to the key
        assert_eq!(c.close(), (vec![of("ana", "1")], true));
        assert_eq!(c.now().text, "EsT");
        assert_eq!(c.close(), (vec![], false));
        // the one that waits goes on
        assert_eq!(c.came("ana", "9", "Cy", sas(), false), Now::Show);
        assert_eq!(c.now().with, "Cy");
        c.forget("ana");
        assert_eq!((at(&c), c.all.len()), (("ana".into(), "idle"), 0));
    }

    #[test]
    fn what_the_user_is_at_stays() {
        let mut c = Checks::default();
        c.put("ana", "verify", "", "");
        c.came("bo", "1", "", E2eeStep::Incoming("Another session".into()), true);
        assert_eq!((at(&c), c.others().len()), (("ana".into(), "verify"), 1));
        // "Later"
        c.seen();
        assert_eq!(at(&c), ("bo".into(), "incoming"));
        // confirmed and closed: it goes on, and its end is said
        c.came("bo", "1", "", sas(), true);
        c.confirm();
        assert_eq!(c.close(), (vec![], false));
        assert_eq!(c.came("bo", "1", "", E2eeStep::Done("Verified".into()), false), Now::Say("Verified".into()));
        // an account is opened with what it is at
        c.came("bo", "2", "Ana", E2eeStep::Waiting("…".into()), false);
        c.open("bo");
        assert_eq!(c.now().check, "2");
        c.open("ana");
        assert_eq!(at(&c), ("ana".into(), "idle"));
    }
}
