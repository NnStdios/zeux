//! What the accounts' encryption has to ask the user. Two kinds:
//!
//! - an account's own business: to set encryption up, verify this session, keep a recovery key.
//!   The account dialog shows one account's, and lists the others'.
//! - checks: emojis compared with somebody, or with another session of one's own. Several may be
//!   under way at once, of one account or of several (both sides of a check, when both accounts are
//!   in this Zeux). They have a dialog of their own, a card each; none replaces another.

use zeux_core::E2eeStep;

/// A check that is only being asked for has no id yet: this and whom it's about.
pub const ASK: &str = "ask:";

/// One of them, as far as it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub account: String,
    /// The check's id, which both sides have; "": the account's own business.
    pub check: String,
    /// Who is verified, by name ("": another session of the account), and their id.
    pub with: String,
    pub who: String,
    /// The other session, when it's one of the account's own.
    pub session: String,
    /// "setup" | "verify" | "key" | "incoming" | "waiting" | "sas" | "confirmed" | "done" | "error"
    pub step: &'static str,
    pub text: String,
    pub emojis: Vec<String>,
}

impl Item {
    fn is(&self, account: &str, check: &str) -> bool {
        self.account == account && self.check == check
    }

    fn card(&self) -> bool {
        !self.check.is_empty()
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
    /// The account dialog shows what's to be shown, and opens if it's closed.
    Account,
    /// The checks' dialog does.
    Checks,
    /// Something ended that isn't on screen.
    Say(String),
    /// The user gave this one up while it was only being asked for: it's to be told now.
    GiveUp(Of),
}

/// A check an answer goes to: its account and its id.
pub type Of = (String, String);

/// A check as its card shows it.
#[derive(Debug, PartialEq)]
pub struct Card<'a> {
    /// The side that was here first, and the other one if that account is in this Zeux too.
    pub sides: Vec<&'a Item>,
    /// "incoming" (the side at `asked` has to answer) | "waiting" | "sas" | "done" | "error"
    pub step: &'static str,
    pub asked: usize,
    /// Both sides show emojis: whether they are the same.
    pub same: Option<bool>,
}

#[derive(Default)]
pub struct Checks {
    all: Vec<Item>,
    /// The account dialog's.
    at: String,
    /// Who was being asked when the user gave that up (account, whom): the check still comes.
    given_up: Vec<Of>,
}

impl Checks {
    fn find(&self, account: &str, check: &str) -> Option<&Item> {
        self.all.iter().find(|i| i.is(account, check))
    }

    fn drop(&mut self, account: &str, check: &str) {
        self.all.retain(|i| !i.is(account, check));
    }

    /// Something came from an account: `new` says which, of what and with whom. `account` and
    /// `checks`: whether these dialogs are open.
    pub fn came(&mut self, mut new: Item, step: E2eeStep, account: bool, checks: bool) -> Now {
        (new.step, new.text, new.emojis) = match step {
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
        if new.card() { self.card_came(new, checks) } else { self.own_came(new, account) }
    }

    // ---------------- an account's own business ----------------

    /// What the account dialog shows; `idle` if the account wants nothing.
    pub fn now(&self) -> Item {
        self.find(&self.at, "").cloned().unwrap_or_else(|| Item { account: self.at.clone(), step: "idle", ..Default::default() })
    }

    /// The other accounts', if it isn't over, in the order it came.
    pub fn others(&self) -> Vec<&Item> {
        self.all.iter().filter(|i| !i.card() && i.account != self.at && !i.over()).collect()
    }

    fn own_came(&mut self, new: Item, open: bool) -> Now {
        let here = open && self.at == new.account;
        if new.step == "idle" {
            self.drop(&new.account, "");
            if here {
                self.next();
            }
            return if open { Now::Account } else { Now::Nothing };
        }
        if new.over() && !here {
            self.drop(&new.account, "");
            return Now::Say(new.text);
        }
        let (account, wants, offers) = (new.account.clone(), new.wants(), new.offers());
        self.keep(new);
        if !open && !wants && !offers {
            return Now::Nothing;
        }
        // what the user is at isn't taken from under them
        let free = match self.now().step {
            "idle" => wants || offers,
            "waiting" => wants,
            _ => false,
        };
        if !here && (!open || free) {
            self.at = account;
        }
        Now::Account
    }

    fn keep(&mut self, new: Item) {
        match self.all.iter_mut().find(|i| i.is(&new.account, &new.check)) {
            Some(i) => *i = new,
            None => self.all.push(new),
        }
    }

    /// The account itself is at this now, as the user asked.
    pub fn put(&mut self, account: &str, step: &'static str, text: &str) {
        self.keep(Item { account: account.into(), step, text: text.into(), ..Default::default() });
        self.at = account.into();
    }

    /// The dialog is for this account now.
    pub fn open(&mut self, account: &str) {
        self.at = account.into();
    }

    /// On to an account with something that is lost if it isn't seen.
    fn next(&mut self) -> bool {
        let found = self.all.iter().find(|i| !i.card() && i.wants()).map(|i| i.account.clone());
        let any = found.is_some();
        self.at = found.unwrap_or(std::mem::take(&mut self.at));
        any
    }

    /// The user is done with what the account dialog shows ("OK", "Later").
    pub fn seen(&mut self) {
        let account = self.at.clone();
        self.drop(&account, "");
        self.next();
    }

    /// The account dialog is closed. `true`: another account needs the user, so it stays open.
    pub fn close(&mut self) -> bool {
        let account = self.at.clone();
        self.all.retain(|i| i.card() || (i.account != account && !i.offers()));
        self.next()
    }

    // ---------------- checks ----------------

    fn card_came(&mut self, mut new: Item, open: bool) -> Now {
        let was = self.find(&new.account, &new.check).map(|i| i.step);
        let asked = format!("{ASK}{}", new.who);
        if let Some(at) = self.given_up.iter().position(|(a, who)| *a == new.account && *who == new.who) {
            match new.step {
                "waiting" | "sas" if new.check == asked => return Now::Nothing,
                "waiting" | "sas" if was.is_none() => {
                    self.given_up.remove(at);
                    return Now::GiveUp((new.account, new.check));
                }
                "error" if new.check == asked => drop(self.given_up.remove(at)),
                _ => {}
            }
        }
        // one the user asked for begins: it takes that one's place
        if !new.check.starts_with(ASK) && matches!(new.step, "waiting" | "sas") {
            if let Some(i) = self.all.iter_mut().find(|i| i.is(&new.account, &asked)) {
                i.check = new.check.clone();
            }
        }
        match new.step {
            "idle" => {
                self.drop(&new.account, &new.check);
                return if open { Now::Checks } else { Now::Nothing };
            }
            "done" | "error" if !open || was.is_none() => {
                self.drop(&new.account, &new.check);
                // (one the user gave up is told of by nobody)
                return if was.is_some() { Now::Say(new.text) } else { Now::Nothing };
            }
            "waiting" if was == Some("confirmed") => new.step = "confirmed",
            _ => {}
        }
        // (why it couldn't be asked comes without their name)
        if new.with.is_empty() {
            new.with = self.find(&new.account, &new.check).map(|i| i.with.clone()).unwrap_or_default();
        }
        // (nor does a session say its name once it's over)
        if new.session.is_empty() {
            new.session = self.find(&new.account, &new.check).map(|i| i.session.clone()).unwrap_or_default();
        }
        // (the emojis stay, for as long as the card does)
        if new.emojis.is_empty() {
            new.emojis = self.find(&new.account, &new.check).map(|i| i.emojis.clone()).unwrap_or_default();
        }
        let wants = new.wants();
        self.keep(new);
        if open || wants { Now::Checks } else { Now::Nothing }
    }

    /// The user asks somebody (or, `with` empty, another session of theirs).
    pub fn ask(&mut self, account: &str, who: &str, with: &str) {
        self.given_up.retain(|(a, w)| a != account || w != who);
        let whom = if with.is_empty() { "your other sessions" } else { with };
        self.keep(Item { account: account.into(), check: format!("{ASK}{who}"), with: with.into(), who: who.into(), step: "waiting", text: format!("Asking {whom}…"), ..Default::default() });
    }

    /// Every check, in the order they came, both sides of one in one card.
    pub fn cards(&self) -> Vec<Card<'_>> {
        let mut cards: Vec<Card> = vec![];
        for i in self.all.iter().filter(|i| i.card()) {
            match cards.iter_mut().find(|c| c.sides[0].check == i.check) {
                Some(c) => c.sides.push(i),
                None => cards.push(Card { sides: vec![i], step: "", asked: 0, same: None }),
            }
        }
        for c in &mut cards {
            let any = |s: &str| c.sides.iter().position(|i| i.step == s);
            c.asked = any("incoming").unwrap_or(0);
            if let [a, b] = c.sides[..] {
                c.same = (!a.emojis.is_empty() && !b.emojis.is_empty()).then(|| a.emojis == b.emojis);
            }
            c.step = if any("error").is_some() {
                "error"
            } else if any("incoming").is_some() {
                "incoming"
            } else if any("sas").is_some() && c.sides.iter().all(|i| !i.emojis.is_empty()) {
                "sas"
            } else if c.sides.iter().all(|i| i.step == "done") {
                "done"
            } else {
                "waiting"
            };
        }
        cards
    }

    /// The emojis of a check are the same. Who that is to be told to: every side that is here,
    /// if they do show the same.
    pub fn confirm(&mut self, check: &str) -> Vec<Of> {
        if !self.cards().iter().any(|c| c.sides[0].check == check && c.step == "sas" && c.same != Some(false)) {
            return vec![];
        }
        let mut to = vec![];
        for i in self.all.iter_mut().filter(|i| i.check == check && i.step == "sas") {
            i.step = "confirmed";
            i.text = format!("Waiting for {} to confirm…", if i.with.is_empty() { "the other session" } else { i.with.as_str() });
            to.push((i.account.clone(), i.check.clone()));
        }
        to
    }

    /// A check is given up, or its card put away once it's over. Who that is to be told to.
    pub fn cancel(&mut self, check: &str) -> Vec<Of> {
        let gone = |i: &Item| i.card() && i.check == check;
        let asking = self.all.iter().filter(|i| gone(i) && i.step == "waiting" && i.check.starts_with(ASK));
        self.given_up.extend(asking.map(|i| (i.account.clone(), i.who.clone())));
        let to = self.all.iter().filter(|i| gone(i) && !i.over()).map(|i| (i.account.clone(), i.check.clone())).collect();
        self.all.retain(|i| !gone(i));
        to
    }

    /// Who shows emojis in a check.
    pub fn showing(&self, check: &str) -> Vec<Of> {
        self.all.iter().filter(|i| i.check == check && i.step == "sas").map(|i| (i.account.clone(), i.check.clone())).collect()
    }

    /// The checks' dialog is closed: what is over goes, what isn't goes on. How many that are.
    pub fn put_away(&mut self) -> usize {
        let over: Vec<String> = self.cards().iter().filter(|c| matches!(c.step, "done" | "error")).map(|c| c.sides[0].check.clone()).collect();
        self.all.retain(|i| !over.contains(&i.check));
        self.cards().len()
    }

    /// The account was removed.
    pub fn forget(&mut self, account: &str) {
        self.all.retain(|i| i.account != account);
        self.given_up.retain(|(a, _)| a != account);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sas() -> E2eeStep {
        E2eeStep::Sas(vec!["🐶 Dog".into(), "🚀 Rocket".into()])
    }

    fn cat() -> E2eeStep {
        E2eeStep::Sas(vec!["🐱 Cat".into()])
    }

    fn waiting() -> E2eeStep {
        E2eeStep::Waiting("…".into())
    }

    /// Something of a check, or ("") of the account's own, while that dialog is open or not.
    fn came(c: &mut Checks, account: &str, check: &str, who: &str, step: E2eeStep, open: bool) -> Now {
        c.came(Item { account: account.into(), check: check.into(), with: who.into(), who: who.into(), ..Default::default() }, step, open, open)
    }

    fn at(c: &Checks) -> (String, &'static str) {
        let i = c.now();
        (i.account, i.step)
    }

    fn of(a: &str, check: &str) -> Of {
        (a.into(), check.into())
    }

    /// Each card's step, and who is on it.
    fn cards(c: &Checks) -> Vec<(&'static str, String)> {
        c.cards().iter().map(|c| (c.step, c.sides.iter().map(|i| i.account.as_str()).collect::<Vec<_>>().join("+"))).collect()
    }

    #[test]
    fn both_sides_in_one_zeux() {
        let mut c = Checks::default();
        c.ask("ana", "bo", "Bo");
        assert_eq!(cards(&c), [("waiting", "ana".into())]);
        // what was asked for gets its id: still one card
        assert_eq!(came(&mut c, "ana", "1", "bo", waiting(), true), Now::Checks);
        assert_eq!(cards(&c), [("waiting", "ana".into())]);
        // he is asked: that's what needs an answer now, on the same card
        came(&mut c, "bo", "1", "ana", E2eeStep::Incoming("Ana wants to verify".into()), true);
        assert_eq!((cards(&c), c.cards()[0].asked), (vec![("incoming", "ana+bo".into())], 1));
        came(&mut c, "bo", "1", "ana", waiting(), true);
        // the emojis are compared once both are there
        came(&mut c, "ana", "1", "bo", sas(), true);
        assert_eq!((cards(&c), c.confirm("1")), (vec![("waiting", "ana+bo".into())], vec![]));
        came(&mut c, "bo", "1", "ana", sas(), true);
        assert_eq!((cards(&c), c.cards()[0].same), (vec![("sas", "ana+bo".into())], Some(true)));
        // one yes is for both, and the emojis stay on screen
        assert_eq!(c.confirm("1"), [of("ana", "1"), of("bo", "1")]);
        came(&mut c, "ana", "1", "bo", waiting(), true);
        assert_eq!((cards(&c), c.cards()[0].same), (vec![("waiting", "ana+bo".into())], Some(true)));
        came(&mut c, "bo", "1", "ana", E2eeStep::Done("Ana is verified".into()), true);
        assert_eq!(cards(&c), [("waiting", "ana+bo".into())]);
        came(&mut c, "ana", "1", "bo", E2eeStep::Done("Bo is verified".into()), true);
        assert_eq!(cards(&c), [("done", "ana+bo".into())]);
        assert_eq!((c.put_away(), c.all.len()), (0, 0));
    }

    #[test]
    fn the_two_sides_differ() {
        let mut c = Checks::default();
        assert_eq!(came(&mut c, "ana", "1", "bo", sas(), false), Now::Checks);
        came(&mut c, "bo", "1", "ana", cat(), true);
        assert_eq!((c.cards()[0].same, c.confirm("1")), (Some(false), vec![]));
        assert_eq!(c.showing("1"), [of("ana", "1"), of("bo", "1")]);
    }

    #[test]
    fn several_at_once() {
        let mut c = Checks::default();
        // the dialog opens for what needs the user, and only for that
        assert_eq!(came(&mut c, "ana", "9", "cy", waiting(), false), Now::Nothing);
        assert_eq!(came(&mut c, "ana", "1", "bo", E2eeStep::Incoming("Bo".into()), false), Now::Checks);
        came(&mut c, "ana", "2", "dee", E2eeStep::Incoming("Dee".into()), true);
        assert_eq!(c.cards().len(), 3);
        // one given up: the others stay, and its end is no news
        assert_eq!(c.cancel("2"), [of("ana", "2")]);
        assert_eq!(came(&mut c, "ana", "2", "dee", E2eeStep::Error("Cancelled".into()), true), Now::Nothing);
        // closed, they go on: one that ends is said, one that needs the user opens it again
        assert_eq!(c.put_away(), 2);
        assert_eq!(came(&mut c, "ana", "1", "bo", E2eeStep::Error("Cancelled".into()), false), Now::Say("Cancelled".into()));
        assert_eq!(came(&mut c, "ana", "9", "cy", sas(), false), Now::Checks);
        assert_eq!(c.confirm("9"), [of("ana", "9")]);
        // one that is over is put away without telling anybody
        came(&mut c, "ana", "9", "cy", E2eeStep::Done("Cy is verified".into()), true);
        assert_eq!((cards(&c), c.cancel("9")), (vec![("done", "ana".into())], vec![]));
        came(&mut c, "ana", "3", "bo", waiting(), true);
        c.forget("ana");
        assert!(c.all.is_empty());
    }

    #[test]
    fn asking_can_fail() {
        let mut c = Checks::default();
        c.ask("ana", "bo", "Bo");
        c.ask("ana", "ana", "");
        came(&mut c, "ana", "ask:bo", "bo", E2eeStep::Error("They haven't set up encryption".into()), true);
        assert_eq!(cards(&c), [("error", "ana".into()), ("waiting", "ana".into())]);
        came(&mut c, "ana", "5", "ana", waiting(), true);
        assert_eq!((c.put_away(), c.cards()[0].sides[0].check.as_str()), (1, "5"));
    }

    #[test]
    fn given_up_while_asking() {
        let mut c = Checks::default();
        c.ask("ana", "bo", "Bo");
        c.cancel("ask:bo");
        // it's told once it has an id, and isn't shown
        assert_eq!(came(&mut c, "ana", "ask:bo", "bo", waiting(), true), Now::Nothing);
        assert_eq!(came(&mut c, "ana", "7", "bo", waiting(), true), Now::GiveUp(of("ana", "7")));
        assert!(c.all.is_empty());
        // what he asks himself is, and so is the next one of ours
        c.ask("ana", "bo", "Bo");
        c.cancel("ask:bo");
        assert_eq!(came(&mut c, "ana", "8", "bo", E2eeStep::Incoming("Bo".into()), true), Now::Checks);
        c.cancel("8");
        c.ask("ana", "bo", "Bo");
        came(&mut c, "ana", "9", "bo", waiting(), true);
        assert_eq!(cards(&c), [("waiting", "ana".into())]);
    }

    #[test]
    fn what_the_user_is_at_stays() {
        let mut c = Checks::default();
        c.put("ana", "verify", "");
        // another account's is listed meanwhile, and a check has its own place
        assert_eq!(came(&mut c, "eve", "", "", E2eeStep::Key("EsT".into()), true), Now::Account);
        came(&mut c, "bo", "1", "", E2eeStep::Incoming("Another session".into()), true);
        assert_eq!((at(&c), c.others().len()), (("ana".into(), "verify"), 1));
        // "Later": a key that is shown once comes next, then nothing
        c.seen();
        assert_eq!((at(&c), c.now().text.as_str()), (("eve".into(), "key"), "EsT"));
        assert!(!c.close());
        assert_eq!((at(&c), c.cards().len()), (("eve".into(), "idle"), 1));
        // closed: what ends is said, an offer opens it
        c.put("ana", "waiting", "Exporting room keys…");
        assert_eq!(came(&mut c, "ana", "", "", E2eeStep::Done("Saved".into()), false), Now::Say("Saved".into()));
        assert_eq!(came(&mut c, "bo", "", "", E2eeStep::Setup, false), Now::Account);
        assert_eq!(at(&c), ("bo".into(), "setup"));
        c.open("ana");
        assert_eq!((at(&c), c.others().len()), (("ana".into(), "idle"), 1));
    }
}
