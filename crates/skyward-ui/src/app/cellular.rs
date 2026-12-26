//! Mobile data: the cards in the phone, the data call the runtime dials for
//! them, the PIN a card waits for, and what the status bar shows of it.
//!
//! The runtime owns the modem. The pages read the snapshot it keeps and ask it
//! for what they want done; they never open the modem themselves.

use super::*;

/// The slots the phone's modem has a card reader for, in the order the pages
/// list them.
pub const SIM_SLOTS: [u8; 2] = [1, 2];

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

/// How mobile data's bytes went between the last two readings of the
/// counters of its interface, which only the status bar shows: which way
/// they went at all, and how many went each second over the time that
/// passed between the readings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flow {
    pub receiving: bool,
    pub sending: bool,
    pub rx: u64,
    pub tx: u64,
}

/// How the card the call goes on was arrived at, which the page says under
/// the row that names it: a card the user chose is theirs whatever else the
/// phone holds, and with none chosen the one the call was last up on is
/// what the phone goes on with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardChoice {
    /// The card the user chose, which is one the phone holds.
    Chosen,
    /// The card the call was last up on, which is the last one that served
    /// a call.
    LastUp,
    /// The first card that is ready, where no call has been up yet.
    FirstReady,
    /// The first card the phone holds, where none of them is ready yet.
    FirstHeld,
    /// No card at all: the slot named is asked for, and the runtime says
    /// there is none in it.
    None,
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

    /// The card in `slot`, as the runtime read it.
    pub fn card(&self, slot: u8) -> Option<&Sim> {
        self.sims.iter().find(|sim| sim.slot == slot)
    }

    /// Whether the phone holds a card in `slot`: a slot no card answered in
    /// is no card to put a call on.
    pub fn holds(&self, slot: u8) -> bool {
        self.card(slot).is_some_and(Sim::holds)
    }

    /// The signal the call's own card has, in the status bar's four bars:
    /// none where the modem measured nothing, and of no card but the one the
    /// call is on, which is the one the runtime measured.
    pub fn call_bars(&self) -> Option<u8> {
        let sim = self.card(self.active_slot?)?;
        let bars = u8::try_from(sim.bars?).ok()?;
        Some(bars.min(4))
    }
}

impl CardChoice {
    /// How the card was arrived at, in the pages' words: none where there is
    /// no card to say anything of, which the page says by naming none.
    pub fn said(self, l: Lang) -> Option<&'static str> {
        use texts::cellular as said;
        Some(l.pick(match self {
            CardChoice::Chosen => said::SLOT_CHOSEN,
            CardChoice::LastUp => said::SLOT_AUTO_LAST,
            CardChoice::FirstReady => said::SLOT_AUTO_READY,
            CardChoice::FirstHeld => said::SLOT_AUTO_HELD,
            CardChoice::None => return None,
        }))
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

    /// Whether the phone holds this card: a slot the modem answered nothing
    /// in is `absent`.
    pub fn holds(&self) -> bool {
        self.state != "absent"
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
        self.state.cellular_card().0
    }

    /// How mobile data's bytes went between the last two readings of its
    /// interface's counters, which only the status bar shows.
    pub fn set_cellular_flow(&mut self, flow: Flow) {
        if self.state.cellular_flow != flow {
            self.state.cellular_flow = flow;
            self.dirty = true;
        }
    }

    /// What the status bar shows of mobile data: the signal as four bars
    /// wherever the modem measured it, the arrows of the bytes going each
    /// way, and how fast they went in all.
    ///
    /// The bars are the call's own card's, and stand only where a
    /// measurement of it holds: a row of empty bars would read as a signal
    /// measured at nothing, which is a different thing from one nothing
    /// measured. Nothing shows at all where there is neither a measurement
    /// nor a call.
    pub fn cell_mark(&self) -> Option<CellMark> {
        let c = self.state.cellular.as_ref()?;
        let level = c.call_bars();
        if level.is_none() && !c.connected {
            return None;
        }
        let flow = self.state.cellular_flow;
        let (speed, unit) = fmt::speed(flow.rx + flow.tx);
        Some(CellMark { level, data: c.connected, receiving: flow.receiving, sending: flow.sending, speed, unit })
    }

    /// Open the list of cards the row that names the one used offers.
    pub fn choose_card(&mut self) {
        self.state.cellular_choosing = true;
        // The page draws the row held down while its list is open.
        self.row_press = None;
        self.row_art = None;
        self.refresh();
    }

    /// The card chosen for the call: a card the phone does not hold is not
    /// one to choose, and says so; any other is kept, and a call already
    /// asked for is dialled again on it. Returns what the runtime is asked
    /// for, which is nothing while no call was asked for.
    pub fn card_chosen(&mut self, slot: u8, now: u64) -> Vec<Effect> {
        self.state.cellular_choosing = false;
        let l = self.state.lang;
        let Some(cell) = self.state.cellular.as_ref() else { return Vec::new() };
        if !cell.holds(slot) {
            let said = texts::cellular::slot_absent(l, u64::from(slot));
            self.say(&said, now);
            self.refresh();
            return Vec::new();
        }
        // The call the runtime holds, or the one it was asked for: either
        // is on the card the call was going on, so a card chosen in its
        // stead is asked for again on the new one.
        let dialling = self.state.cellular_on || cell.enabled || cell.connected;
        let was = self.state.cellular_card().0;
        self.state.cellular_slot = Some(slot);
        self.state.cellular_reply = None;
        self.refresh();
        match dialling && was != slot {
            true => vec![Effect::Cellular(true)],
            false => Vec::new(),
        }
    }

    /// Open the PIN page for the card in `slot`, empty.
    pub(super) fn ask_pin(&mut self, slot: u8) {
        self.state.pin_slot = slot;
        self.state.pin_digits.clear();
        self.state.layer = Layer::Digits;
        self.open(Screen::CellularPin);
    }
}

impl State {
    /// The card the data call goes on, and how it was arrived at: the one
    /// the user chose while the phone holds it; else the one the call was
    /// last up on; else the first card that is ready; else the first the
    /// phone holds; and with no card at all slot 1, which the runtime
    /// refuses as a slot with no card in it.
    pub fn cellular_card(&self) -> (u8, CardChoice) {
        let Some(cell) = self.cellular.as_ref() else {
            return (self.cellular_slot.unwrap_or(1), CardChoice::None);
        };
        if let Some(slot) = self.cellular_slot.filter(|&slot| cell.holds(slot)) {
            return (slot, CardChoice::Chosen);
        }
        if let Some(slot) = cell.active_slot.filter(|&slot| cell.holds(slot)) {
            return (slot, CardChoice::LastUp);
        }
        if let Some(sim) = cell.sims.iter().find(|sim| sim.state == "ready") {
            return (sim.slot, CardChoice::FirstReady);
        }
        if let Some(sim) = cell.sims.iter().find(|sim| sim.holds()) {
            return (sim.slot, CardChoice::FirstHeld);
        }
        (self.cellular_slot.unwrap_or(1), CardChoice::None)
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

    #[test]
    fn the_card_the_call_goes_on_is_chosen_from_the_list_its_row_opens() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Home, W, H, PPD);
        let mut view = snapshot(vec![card(1, "ready", 3), card(2, "ready", 3)], None);
        view.active_slot = Some(1);
        app.set_cellular(Some(Cellular::from_view(&view)));
        tap(&mut app, &f, &i, Action::Open(Screen::Cellular));
        assert!(!app.frame(&f, &i).hits.iter().any(|h| h.action == Action::PickCard(2)), "the list is shut until its row is touched");
        assert!(tap(&mut app, &f, &i, Action::ChooseCard).is_empty());
        assert!(app.state.cellular_choosing, "the row opens the list of cards");
        let picks: Vec<Action> = app.frame(&f, &i).hits.iter().map(|h| h.action).filter(|a| matches!(a, Action::PickCard(_))).collect();
        assert_eq!(picks, vec![Action::PickCard(1), Action::PickCard(2)], "each card the modem has");
        assert_eq!(tap(&mut app, &f, &i, Action::PickCard(2)), vec![Effect::Cellular(true)], "a call asked for is dialled again on the card chosen");
        assert!(!app.state.cellular_choosing, "the list closes on the card chosen");
        assert_eq!(app.state.cellular_card(), (2, CardChoice::Chosen));
    }

    #[test]
    fn the_card_the_call_goes_on_is_the_one_chosen_else_the_one_last_up_else_the_first_ready() {
        let mut app = App::new(Screen::Home, W, H, PPD);
        app.set_cellular(Some(Cellular::from_view(&snapshot(vec![card(1, "pin_required", 3), card(2, "ready", 3)], None))));
        assert_eq!(app.state.cellular_card(), (2, CardChoice::FirstReady), "no call has been up, so the first card that is ready");
        assert_eq!(app.cellular_subscription(), 2);
        // A call was up on slot 1 before: that is the card it goes on.
        let mut view = snapshot(vec![card(1, "ready", 3), card(2, "ready", 3)], None);
        view.active_slot = Some(1);
        view.enabled = false;
        app.set_cellular(Some(Cellular::from_view(&view)));
        assert_eq!(app.state.cellular_card(), (1, CardChoice::LastUp), "the card the call was last up on");
        assert_eq!(app.cellular_subscription(), 1);
        // The card chosen is kept for the next call with mobile data off.
        assert!(app.card_chosen(2, 0).is_empty());
        assert_eq!(app.state.cellular_card(), (2, CardChoice::Chosen));
        assert_eq!(app.cellular_subscription(), 2, "the runtime is told the card chosen");
        // A card that is no longer in the phone is not one to go on with, and
        // one that is not there at all is not one to choose.
        let mut view = snapshot(vec![card(1, "ready", 3), card(2, "absent", 0)], None);
        view.active_slot = Some(1);
        view.enabled = false;
        app.set_cellular(Some(Cellular::from_view(&view)));
        assert_eq!(app.state.cellular_card(), (1, CardChoice::LastUp));
        assert!(app.card_chosen(2, 0).is_empty());
        assert_eq!(toast(&app), Some("卡 2 未插卡，不能选。"));
        assert_eq!(app.state.cellular_slot, Some(2), "the choice stands as it was");
    }

    #[test]
    fn a_card_chosen_while_a_call_is_up_asks_the_runtime_for_the_call_on_it() {
        let mut app = App::new(Screen::Home, W, H, PPD);
        let mut view = snapshot(vec![card(1, "ready", 3), card(2, "ready", 3)], None);
        view.state = String::from("connected");
        view.connected = true;
        view.active_slot = Some(1);
        app.set_cellular(Some(Cellular::from_view(&view)));
        assert_eq!(app.state.cellular_card(), (1, CardChoice::LastUp));
        assert_eq!(app.card_chosen(2, 10), vec![Effect::Cellular(true)], "the call is dialled again on the card chosen");
        assert_eq!(app.state.cellular_card(), (2, CardChoice::Chosen));
        assert_eq!(app.cellular_subscription(), 2);
        assert!(app.card_chosen(2, 20).is_empty(), "the card the call goes on already asks for nothing");
        assert!(app.card_chosen(1, 30) == vec![Effect::Cellular(true)], "another card is asked for");
        assert_eq!(app.state.cellular_card(), (1, CardChoice::Chosen));
    }

    #[test]
    fn the_status_bar_shows_the_signal_of_the_card_the_call_is_on_and_the_data_it_carries() {
        let mut app = App::new(Screen::Home, W, H, PPD);
        assert!(app.cell_mark().is_none(), "a phone with no modem has no mark");
        let mut view = snapshot(vec![card(1, "ready", 3), card(2, "ready", 3)], None);
        app.set_cellular(Some(Cellular::from_view(&view)));
        assert!(app.cell_mark().is_none(), "no call is up and the modem measured nothing");
        // A call up on slot 1: the bars are that card's, and of no other.
        view.state = String::from("connected");
        view.connected = true;
        view.active_slot = Some(1);
        view.cards = vec![
            CardView { slot: 1, subscription: 1, state: "ready".into(), retries: Some(3), bars: Some(3), dbm: Some(-80), ..CardView::default() },
            CardView { slot: 2, subscription: 2, state: "ready".into(), retries: Some(3), bars: Some(4), ..CardView::default() },
        ];
        app.set_cellular(Some(Cellular::from_view(&view)));
        let mark = app.cell_mark().expect("the bar shows a call that is up");
        assert_eq!((mark.level, mark.data), (Some(3), true), "the bars are the call's own card's");
        assert_eq!((mark.receiving, mark.sending, mark.speed.as_str(), mark.unit), (false, false, "0.00", "KB/s"));
        app.set_cellular_flow(Flow { receiving: true, sending: false, rx: 42_000, tx: 0 });
        let mark = app.cell_mark().unwrap();
        assert_eq!((mark.receiving, mark.sending, mark.speed.as_str()), (true, false, "41.0"), "the bytes and how fast they went");
        // A call asked for but not up, with nothing measured: no mark at all.
        let mut view = view.clone();
        view.connected = false;
        view.state = String::from("pin_required");
        view.active_slot = None;
        app.set_cellular(Some(Cellular::from_view(&view)));
        assert!(app.cell_mark().is_none(), "a call held back by a PIN shows nothing");
    }
}
