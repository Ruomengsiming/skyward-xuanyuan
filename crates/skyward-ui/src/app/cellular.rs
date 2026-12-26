//! Mobile data: the cards in the phone, the data call the runtime dials for
//! them, the PIN a card waits for, and what the status bar shows of it.
//!
//! The runtime owns the modem. The pages read the snapshot it keeps and ask it
//! for what they want done; they never open the modem themselves.

use super::*;

/// A card in the phone, as the runtime read it off the modem: the slot it is
/// in, the state UIM reports of it, the network it is of, and the signal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sim {
    /// The slot the card is in: 1 or 2.
    pub slot: u8,
    /// The subscription a call on this card is bound to: the slot itself.
    pub subscription: u8,
    /// The state UIM reports of it: `ready`, `pin_required`, `puk_required`,
    /// `blocked` or `initializing`, and `absent` for a slot with no card in it.
    pub state: String,
    /// The PIN attempts the card has left.
    pub retries: Option<u32>,
    /// The network the card is of, as the SIM names itself, where it names one.
    pub operator: Option<String>,
    /// The serving network's MCC and MNC as digits, as the modem named them.
    pub plmn: Option<String>,
    /// The signal in four bars, and in dBm, where the modem answered for it.
    pub bars: Option<u32>,
    pub dbm: Option<i32>,
    /// The radio the modem is registered on, as the pages write it.
    pub technology: String,
}

/// A card whose PIN the user has to enter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PinNeeded {
    pub slot: u8,
    pub retries: Option<u32>,
    /// The card is blocked: only its PUK opens it.
    pub blocked: bool,
    /// The card wants its PUK.
    pub puk: bool,
}

/// Mobile data, as the runtime last read it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cellular {
    /// The phone has a modem, and there is mobile data to offer.
    pub available: bool,
    /// A data call is asked for, up or not.
    pub enabled: bool,
    pub connected: bool,
    /// The phase the run is in: `off`, `starting`, `connecting`,
    /// `pin_required`, `puk_required`, `blocked`, `connected` or `failed`.
    pub state: String,
    /// What the run last said: its last step, or why it stopped.
    pub message: String,
    /// The cards, one for each slot the modem has.
    pub sims: Vec<Sim>,
    /// The slot the call is on, once it is up.
    pub active_slot: Option<u8>,
    /// The APN asked for, empty where none was.
    pub apn: String,
    /// The APN the call was dialled on, as the card named it.
    pub effective_apn: String,
    /// The address the call was given, and the interface it rides on.
    pub address: Option<String>,
    pub interface: Option<String>,
    /// The card waiting for its PIN.
    pub pin: Option<PinNeeded>,
}

/// One card as the runtime hands it over.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CardView {
    pub slot: u8,
    pub subscription: u8,
    pub state: String,
    pub retries: Option<u32>,
    pub operator: Option<String>,
    pub plmn: Option<String>,
    pub bars: Option<u32>,
    pub dbm: Option<i32>,
    pub technology: String,
}

/// What the runtime read of the modem and the call, as one snapshot: the host
/// takes one with `skyward::cellular::view()` and hands it over to
/// [`Cellular::from_view`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub available: bool,
    pub enabled: bool,
    pub connected: bool,
    pub state: String,
    pub message: String,
    pub cards: Vec<CardView>,
    pub active_slot: Option<u8>,
    pub apn: String,
    pub effective_apn: String,
    pub address: Option<String>,
    pub interface: Option<String>,
    pub pin_needed: Option<PinNeeded>,
}

impl Cellular {
    /// How mobile data stands, as the runtime read it.
    pub fn from_view(view: &Snapshot) -> Cellular {
        Cellular {
            available: view.available,
            enabled: view.enabled,
            connected: view.connected,
            state: view.state.clone(),
            message: view.message.clone(),
            sims: view.cards.iter().map(Sim::from_view).collect(),
            active_slot: view.active_slot,
            apn: view.apn.clone(),
            effective_apn: view.effective_apn.clone(),
            address: view.address.clone(),
            interface: view.interface.clone(),
            pin: view.pin_needed.clone(),
        }
    }

    /// How the connection stands, in the pages' words: none for a phase this
    /// build does not know, which the page shows as the runtime wrote it
    /// rather than under a word of its own.
    pub fn standing(&self, l: Lang) -> Option<&'static str> {
        use texts::cellular as said;
        Some(l.pick(match self.state.as_str() {
            "off" => said::OFF,
            "starting" => said::STARTING,
            "connecting" => said::CONNECTING,
            "connected" => said::CONNECTED,
            "pin_required" => said::PIN_REQUIRED,
            "puk_required" => said::PUK_REQUIRED,
            "blocked" => said::BLOCKED,
            "failed" => said::FAILED,
            _ => return None,
        }))
    }

    /// Whether a card's PIN is what holds the call up: a card that wants its
    /// PUK or that is blocked is not answered from here.
    pub fn waiting_for_pin(&self) -> bool {
        self.pin.as_ref().is_some_and(|pin| !pin.puk && !pin.blocked)
    }

    /// The APN the page names: what the call was dialled on, while one is up;
    /// else the name the user last applied, which is what the next call is
    /// dialled on; and nothing where neither is known, which the page says in
    /// words of its own rather than standing as an empty value.
    pub fn apn_shown<'a>(&'a self, saved: &'a str) -> Option<&'a str> {
        match self.effective_apn.is_empty() {
            false => Some(&self.effective_apn),
            true => (!saved.is_empty()).then_some(saved),
        }
    }

    /// Whether the runtime's own words say something the pages cannot: why it
    /// stopped.
    pub fn complains(&self) -> bool {
        !self.message.is_empty() && matches!(self.state.as_str(), "failed" | "pin_required" | "puk_required" | "blocked")
    }

    /// Where the APN the page names came from, in the pages' words: the name
    /// the user gave, else the one the modem resolved for the card, which is
    /// what an empty name asks for. None where nothing is known, which is where
    /// there is nothing to say of it.
    ///
    /// `saved` is the name the user last applied, which stands apart from what
    /// the runtime reports because a call that is not up has resolved nothing:
    /// the name the next call is dialled on is still the user's.
    pub fn apn_from(&self, saved: &str, l: Lang) -> Option<&'static str> {
        use texts::cellular as said;
        match (self.apn.is_empty() && saved.is_empty(), self.effective_apn.is_empty()) {
            (false, _) => Some(l.pick(said::APN_FROM_USER)),
            (true, false) => Some(l.pick(said::APN_FROM_CARD)),
            (true, true) => None,
        }
    }
}

impl Sim {
    /// How the runtime handed the card over.
    pub fn from_view(view: &CardView) -> Sim {
        Sim {
            slot: view.slot,
            subscription: view.subscription,
            state: view.state.clone(),
            retries: view.retries,
            operator: view.operator.clone(),
            plmn: view.plmn.clone(),
            bars: view.bars,
            dbm: view.dbm,
            technology: view.technology.clone(),
        }
    }

    /// How the card stands, in the pages' words: none for a state this build
    /// does not know, which the page shows as the modem named it.
    pub fn standing(&self, l: Lang) -> Option<&'static str> {
        use texts::cellular as said;
        Some(l.pick(match self.state.as_str() {
            "ready" => said::READY,
            "absent" => said::ABSENT,
            "initializing" => said::INITIALIZING,
            "pin_required" => said::PIN_REQUIRED,
            "puk_required" => said::PUK_REQUIRED,
            "blocked" => said::BLOCKED,
            _ => return None,
        }))
    }

    /// The carrier the pages name: the name this build knows for the PLMN the
    /// modem read off the serving network, else the name the SIM gives of
    /// itself, else the PLMN's digits, which are what the network actually
    /// says rather than a guess at a carrier. None where neither is known.
    pub fn carrier(&self, l: Lang) -> Option<String> {
        if let Some(name) = self.plmn.as_deref().and_then(|plmn| fmt::carrier(l, plmn)) {
            return Some(name.to_string());
        }
        match &self.operator {
            Some(name) if !name.is_empty() => Some(name.clone()),
            _ => self.plmn.clone(),
        }
    }

    /// How many of the fan's three arcs the signal lights: none where the
    /// modem did not measure it, since an empty fan would read as a signal
    /// measured at nothing.
    pub fn fan(&self) -> Option<u8> {
        self.bars.map(|bars| fmt::cell_signal_level(i32::try_from(bars).unwrap_or(i32::MAX)))
    }
}

impl App {
    /// How mobile data stands, as the runtime last read it: none on a phone
    /// whose modem the configuration does not name.
    pub fn set_cellular(&mut self, c: Option<Cellular>) {
        if self.state.cellular == c {
            return;
        }
        self.state.cellular = c;
        if matches!(self.screen(), Screen::Home | Screen::Cellular | Screen::CellularPin | Screen::CellularApn) {
            self.refresh();
        }
        self.dirty = true;
    }

    /// The switch was turned: the runtime is asked, and nothing here is
    /// assumed of the answer, since it is the one that holds the modem.
    pub fn cellular_asked(&mut self, on: bool) -> Effect {
        self.state.cellular_on = on;
        self.state.cellular_reply = None;
        self.refresh();
        Effect::Cellular(on)
    }

    /// The APN typed was applied: it is the name a call is dialled on from now
    /// on, and it is kept whatever comes of asking, since it is the user's
    /// choice and not the modem's answer. The page it was typed on is left for
    /// the one that shows it.
    ///
    /// The call is dialled again on it only where one is asked for or up: with
    /// mobile data off the name is kept for the next call rather than opening
    /// one behind the switch the user left off, which a page that turned
    /// mobile data on by itself would be lying about.
    pub fn apn_asked(&mut self, apn: String, now: u64) -> Vec<Effect> {
        let dialling = self.state.cellular_on || self.state.cellular.as_ref().is_some_and(|c| c.enabled || c.connected);
        self.state.apn_set = apn.clone();
        self.state.cellular_reply = None;
        self.refresh();
        if dialling {
            return vec![Effect::SetApn(apn)];
        }
        let l = self.state.lang;
        self.say(l.pick(texts::cellular::APN_KEPT_OFF), now);
        Vec::new()
    }

    /// What the runtime answered a command with: nothing where it went, and
    /// its own words where it would not, which the page shows as it wrote them.
    pub fn cellular_told(&mut self, reply: Result<(), String>) {
        self.state.cellular_reply = reply.err();
        if matches!(self.screen(), Screen::Cellular | Screen::CellularPin) {
            self.refresh();
        }
    }

    /// The card the call goes on: the one it is on already, else the first
    /// card that is ready, else the first.
    pub fn cellular_subscription(&self) -> u8 {
        self.state
            .cellular
            .as_ref()
            .and_then(|c| c.active_slot.or_else(|| c.sims.iter().find(|sim| sim.state == "ready").map(|sim| sim.slot)))
            .unwrap_or(1)
    }

    /// Open the PIN page for the card in `slot`, empty.
    pub(super) fn ask_pin(&mut self, slot: u8) {
        self.state.pin_slot = slot;
        self.state.pin_digits.clear();
        self.state.layer = Layer::Digits;
        self.open(Screen::CellularPin);
    }
}

/// What turns down a PIN the modem cannot take: four to eight digits and
/// nothing else.
pub(super) fn valid_pin(pin: &str) -> bool {
    (4..=8).contains(&pin.len()) && pin.chars().all(|ch| ch.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::*;

    fn card(slot: u8, state: &str, retries: u32) -> CardView {
        CardView { slot, subscription: slot, state: state.into(), retries: Some(retries), ..CardView::default() }
    }

    fn snapshot(cards: Vec<CardView>, pin_needed: Option<PinNeeded>) -> Snapshot {
        Snapshot { available: true, enabled: true, state: "pin_required".into(), cards, pin_needed, ..Snapshot::default() }
    }

    #[test]
    fn both_slots_are_shown_with_the_card_each_holds() {
        let view = snapshot(
            vec![
                CardView { slot: 1, subscription: 1, state: "pin_required".into(), retries: Some(3), ..CardView::default() },
                CardView { slot: 2, subscription: 2, state: "ready".into(), retries: Some(3), plmn: Some("46011".into()), dbm: Some(-80), bars: Some(3), technology: "LTE".into(), ..CardView::default() },
            ],
            Some(PinNeeded { slot: 1, retries: Some(3), blocked: false, puk: false }),
        );
        let cell = Cellular::from_view(&view);
        assert_eq!(cell.sims.len(), 2, "a phone with two cards shows both");
        assert_eq!((cell.sims[0].slot, cell.sims[0].state.as_str()), (1, "pin_required"));
        assert_eq!((cell.sims[1].slot, cell.sims[1].standing(Lang::Hans)), (2, Some("就绪")));
        assert_eq!(cell.sims[0].standing(Lang::En), Some("SIM PIN required"));
        assert_eq!(cell.sims[1].carrier(Lang::Hans).as_deref(), Some("中国电信"), "the PLMN names the carrier this build knows");
        assert_eq!(cell.sims[1].fan(), Some(3));
        assert_eq!((cell.sims[1].dbm, cell.sims[1].technology.as_str()), (Some(-80), "LTE"));
        assert!(cell.waiting_for_pin());
        assert_eq!(cell.standing(Lang::En), Some("SIM PIN required"));
        assert_eq!(cell.sims[0].carrier(Lang::En), None, "a card the modem said nothing of names no carrier");
    }

    #[test]
    fn a_card_that_wants_its_puk_or_is_blocked_is_not_typed_into() {
        for (blocked, puk) in [(false, true), (true, false)] {
            let pin = PinNeeded { slot: 1, retries: Some(0), blocked, puk };
            let cell = Cellular::from_view(&snapshot(vec![card(1, "puk_required", 0)], Some(pin)));
            assert!(!cell.waiting_for_pin(), "a PUK and a blocked card are not answered from the pages");
        }
    }

    #[test]
    fn the_switch_asks_the_runtime_and_its_refusal_shows_in_its_own_words() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Home, W, H, PPD);
        let entry = |app: &mut App| app.frame(&f, &i).hits.iter().any(|h| h.action == Action::Open(Screen::Cellular));
        assert!(!entry(&mut app), "a phone with no modem has no mobile data");
        let off = Snapshot { available: true, state: "off".into(), cards: vec![card(1, "ready", 3)], ..Snapshot::default() };
        app.set_cellular(Some(Cellular::from_view(&off)));
        assert!(entry(&mut app));
        assert_eq!(tap(&mut app, &f, &i, Action::Open(Screen::Cellular)), Vec::new());
        assert_eq!(app.screen(), Screen::Cellular);
        assert_eq!(tap(&mut app, &f, &i, Action::Toggle(Switch::Cellular)), vec![Effect::Cellular(true)]);
        assert!(app.state.cellular.as_ref().unwrap().enabled, "the switch moves at once");
        app.cellular_told(Err(String::from("the modem answered nothing")));
        assert_eq!(app.state.cellular_reply.as_deref(), Some("the modem answered nothing"));
        assert_eq!(tap(&mut app, &f, &i, Action::Toggle(Switch::Cellular)), vec![Effect::Cellular(false)]);
    }

    #[test]
    fn a_pin_is_typed_on_the_keyboard_and_sent_for_the_card_it_is_of() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Home, W, H, PPD);
        app.set_cellular(Some(Cellular::from_view(&snapshot(
            vec![card(1, "ready", 3), card(2, "pin_required", 3)],
            Some(PinNeeded { slot: 2, retries: Some(3), blocked: false, puk: false }),
        ))));
        tap(&mut app, &f, &i, Action::Open(Screen::Cellular));
        assert_eq!(tap(&mut app, &f, &i, Action::OpenPin(2)), Vec::new());
        assert_eq!(app.screen(), Screen::CellularPin);
        assert_eq!(app.state.layer, Layer::Digits, "the PIN's page opens on the digits");
        let type_in = |app: &mut App, text: &str| {
            for ch in text.chars() {
                tap(app, &f, &i, Action::Type(Cap::Char(ch)));
            }
        };
        type_in(&mut app, "12");
        assert!(tap(&mut app, &f, &i, Action::Type(Cap::Enter)).is_empty(), "too short to be a PIN");
        assert_eq!(toast(&app), Some("SIM 卡 PIN 是 4 到 8 位数字"));
        assert_eq!(app.state.pin_digits.as_str(), "", "a PIN typed is not held on to, however it is answered");
        type_in(&mut app, "1234");
        let fx = tap(&mut app, &f, &i, Action::Type(Cap::Enter));
        assert_eq!(format!("{fx:?}"), r#"[VerifyPin { slot: 2, pin: Secret(4 characters) }]"#, "what is printed leaves the PIN out");
        assert_eq!(app.screen(), Screen::Cellular, "the page shows how it goes");
        assert_eq!(app.state.pin_digits.as_str(), "", "the PIN typed is not held on to");
    }

    #[test]
    fn an_apn_is_typed_on_its_own_page_and_applying_it_asks_for_that_one() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Home, W, H, PPD);
        let mut view = snapshot(vec![card(1, "ready", 3)], None);
        view.effective_apn = String::from("ctnet");
        app.set_cellular(Some(Cellular::from_view(&view)));
        tap(&mut app, &f, &i, Action::Open(Screen::Cellular));
        assert_eq!(tap(&mut app, &f, &i, Action::OpenApn), Vec::new());
        assert_eq!(app.screen(), Screen::CellularApn);
        assert_eq!(app.state.apn_draft.as_str(), "ctnet", "the field opens on the name the call is dialled on");
        for _ in 0..5 {
            tap(&mut app, &f, &i, Action::Type(Cap::Backspace));
        }
        for ch in "cmnet".chars() {
            tap(&mut app, &f, &i, Action::Type(Cap::Char(ch)));
        }
        assert_eq!(tap(&mut app, &f, &i, Action::Type(Cap::Enter)), vec![Effect::SetApn(String::from("cmnet"))]);
        assert_eq!(app.state.apn_set, "cmnet");
        assert_eq!(app.screen(), Screen::Cellular);
        // With mobile data off the name is kept for the next call.
        app.state.cellular_on = false;
        app.set_cellular(Some(Cellular::from_view(&Snapshot { enabled: false, connected: false, state: "off".into(), ..view })));
        tap(&mut app, &f, &i, Action::OpenApn);
        assert!(tap(&mut app, &f, &i, Action::Type(Cap::Enter)).is_empty());
        assert_eq!(app.state.apn_set, "ctnet");
        assert_eq!(toast(&app), Some("已保存。移动数据是关闭的，开启后会用它拨号。"));
    }
}
