//! A run through the level ladder.
//!
//! [`Session`] is the seam where progression lives: today it unlocks the next
//! level when you clear one, and later the Archipelago layer will answer the
//! same question (which levels may be played) from received items instead.

use crate::board::Pos;
use crate::game::{Event, Game, Status, EV_AP_CLEAR, EV_EARNED, EV_ITEM};
use crate::level::{levels, LevelSpec};
use crate::options::{Kind, Options, SETTINGS, TOGGLE_LABELS};
use crate::progression::{
    ap_gems_per_level, fill_seed, goal, item_index, item_name, item_pool, items, location_index,
    location_name, locations, solo_placement, Class, Consumable, Inventory, Item, Location, Reached,
    Tier, Trap, LONGEST_CHAIN, LONGEST_MATCH, NO_LOCATION, SHORTEST_CHAIN, SHORTEST_MATCH,
};
use crate::rng::Rng;

pub struct Session {
    levels: Vec<LevelSpec>,
    index: usize,
    /// How many levels the player may pick from, counting from the first.
    unlocked: usize,
    /// Deals each level's board seed, in the order the levels are started.
    ///
    /// Starting a level draws the next one rather than deriving it from the
    /// level's place in the ladder, so coming back to a level deals a fresh
    /// board. A seed that happens to lay out badly is then one restart away
    /// from a better one instead of something to grind against, which matters
    /// once a level can be replayed for a score.
    ///
    /// The run as a whole stays reproducible: the same run seed walked through
    /// the same levels in the same order deals the same boards, which is what
    /// the tests and the screenshot tooling rely on.
    deal: Rng,
    /// What the run has been given. A solo run finds it by clearing levels;
    /// under Archipelago the same inventory is filled from the multiworld.
    inventory: Inventory,
    /// Locations this run has already checked, by id.
    ///
    /// The record that stops a location paying twice, which matters now that
    /// move items stack: without it, reaching a three long chain again would
    /// keep handing moves over. Written into the save so a returning run keeps
    /// what it found, and keeps not being able to find it again.
    checked: Vec<u32>,
    /// Locations this run took by playing, by id: a subset of `checked`.
    ///
    /// Only read under [`Session::earned_only`], where a location the room
    /// checked for the player is not progress. A multiworld hands back the
    /// rest from its own store, through [`Session::restore_earned`].
    earned: Vec<u32>,
    /// What each location holds, dealt once when the run opens from the run's
    /// own seed. Working it out walks the whole ladder by reachability, which
    /// is not something to do on the frame a level is cleared.
    ///
    /// Unread while `remote` is set: a multiworld dealt its own.
    placement: Vec<Option<Item>>,
    /// Whether a multiworld owns what the locations hold.
    ///
    /// Clear, this run deals its own progression and checking a location hands
    /// over whatever [`Session::holds`] found there. Set, the locations carry
    /// on recording what has been checked and pay out nothing: what each one
    /// was worth is the server's to say, and it arrives separately, through
    /// [`Session::receive_id`], from wherever in the multiworld it was placed.
    ///
    /// One flag rather than a second kind of session, because everything else
    /// about a run is the same either way. What changes is only who answers
    /// the one question.
    remote: bool,
    /// The best score each level has been beaten with, this run, by level.
    ///
    /// Kept beside the marks rather than worked out on the page, because when
    /// a score counts is the same question the marks answer and it should not
    /// have two answers: a level is beaten from the moment it is cleared, the
    /// score climbs through the flourish after that, and an attempt that ran
    /// out of moves scored nothing that any of this is about.
    ///
    /// Zero means the level has never been beaten. Not part of the
    /// progression, so no location holds it and no rule reads it.
    best_scores: Vec<u64>,
    /// How long a beaten level holds still while the page finishes showing
    /// its goals met; see [`Phase::Tallying`]. The page's number, handed over
    /// once and applied to every level this run deals.
    goal_hold_ms: f32,
    /// What the run was dealt from, kept so changing a setting can deal the
    /// same run again rather than a different one.
    seed: u64,
    /// What sort of run this is. Fixed once it has started: see
    /// [`Session::set_option`].
    options: Options,
    /// Things that happened to the run rather than to the board, raised
    /// alongside the board's own so the page has one stream to watch.
    events: Vec<Event>,
    game: Game,
    name_buf: Vec<u8>,
    names_blob: Vec<u8>,
    item_names_blob: Vec<u8>,
    location_names_blob: Vec<u8>,
    option_table_blob: Vec<u8>,
}

/// The settings table as one line per setting. See [`Session::option_table`].
fn option_table_text() -> Vec<u8> {
    let lines = SETTINGS.iter().map(|setting| {
        let mut fields = vec![
            setting.key.to_string(),
            setting.label.to_string(),
            setting.about.to_string(),
            // Whether the solo screen draws it. Carried for every setting
            // rather than inferred from the kind, which is what the page used
            // to do: it skipped the weights because they were weights, and
            // then a hidden *range* turned up. See `Setting::on_screen`.
            if setting.on_screen { "yes" } else { "no" }.to_string(),
        ];
        match setting.kind {
            // The step is left out on purpose: the screen asks the engine to
            // move a setting one step rather than working the new value out
            // itself, so it is the engine's business how far a step is. See
            // `tg_step_option`.
            Kind::Range { low, high, step: _ } => {
                fields.push("range".to_string());
                fields.push(setting.default.to_string());
                fields.push(low.to_string());
                fields.push(high.to_string());
            }
            // Handed over as a choice of two, because on the screen it is one:
            // a row that says Off and On and cycles between them. Its own word
            // all the same, so the page could tell them apart if it ever had a
            // reason to. What the difference is really for is the yaml, which
            // is the apworld's end of the table rather than this one.
            // Carried across all the same, and the screen skips it: leaving
            // it out would shift every setting after it, and what the page
            // sets a setting by is its place in this list.
            Kind::Weight { group } => {
                fields.push("weight".to_string());
                fields.push(setting.default.to_string());
                fields.push(group.to_string());
            }
            Kind::Toggle => {
                fields.push("toggle".to_string());
                fields.push(setting.default.to_string());
                for (value, label) in TOGGLE_LABELS.iter().enumerate() {
                    fields.push(format!("{value}={label}"));
                }
            }
            Kind::Choice(choices) => {
                fields.push("choice".to_string());
                fields.push(setting.default.to_string());
                for choice in choices {
                    fields.push(format!("{}={}", choice.value, choice.label));
                }
            }
        }
        fields.join("\t")
    });
    blob(lines)
}

/// Joins names into the newline separated blob the ABI hands over.
fn blob(names: impl Iterator<Item = String>) -> Vec<u8> {
    names.collect::<Vec<_>>().join("\n").into_bytes()
}

impl Session {
    /// Opens a run set up however a fresh one is set up.
    pub fn new(seed: u64) -> Self {
        Session::set_up(seed, Options::default())
    }

    /// Opens a run. The seed is the whole run: it deals every board, and it
    /// deals the progression, so two players on the same seed play the same
    /// game and nobody else plays theirs. The options are what sort of run it
    /// is, and they are fixed for its whole length.
    pub fn set_up(seed: u64, options: Options) -> Self {
        let levels = levels();
        let first = levels.first().expect("the ladder is never empty");
        let mut deal = Rng::new(seed);
        // A run starts holding nothing, so the opener plays as plain matching
        // however much its own rules would otherwise allow.
        let inventory = Inventory::empty();
        let mut session = Session {
            // A fresh run has checked nothing, so the opening level carries
            // its whole allowance.
            game: open_level(
                0,
                first,
                &inventory,
                deal.next_u64(),
                ApGems {
                    odds: options.ap_gem_odds,
                    wanted: ap_gems_per_level(levels.len(), &options),
                },
            ),
            levels: levels.clone(),
            index: 0,
            unlocked: 1,
            deal,
            inventory,
            checked: Vec::new(),
            earned: Vec::new(),
            placement: solo_placement(levels.len(), fill_seed(seed), &options),
            // A run is its own until something tells it otherwise. The session
            // is opened before there is any connection to know about.
            remote: false,
            best_scores: vec![0; levels.len()],
            goal_hold_ms: 0.0,
            seed,
            options,
            events: Vec::new(),
            name_buf: Vec::new(),
            names_blob: Vec::new(),
            item_names_blob: Vec::new(),
            location_names_blob: Vec::new(),
            option_table_blob: option_table_text(),
        };
        let count = session.levels.len();
        session.names_blob =
            blob(session.levels.iter().map(|level| level.name.to_string()));
        session.item_names_blob = blob(items(count).into_iter().map(item_name));
        session.location_names_blob = blob(locations(count).into_iter().map(location_name));
        session.sync_name();
        session
    }

    pub fn game(&self) -> &Game {
        &self.game
    }

    /// What sort of run this is.
    pub fn options(&self) -> &Options {
        &self.options
    }

    /// Changes one setting, which starts the run over.
    ///
    /// Not an edit to a game in progress: the settings decide how many items
    /// there are and what the rules ask for, so a run half played under one
    /// set and half under another is not a run anybody could describe. What
    /// this does is deal the same seed again under the new setting, which is
    /// the only honest reading of changing your mind before you start.
    ///
    /// Returns whether it took. A value the setting does not allow leaves
    /// everything alone.
    pub fn set_option(&mut self, at: usize, value: u32) -> bool {
        let mut wanted = self.options;
        if !wanted.set(at, value) {
            return false;
        }
        if wanted == self.options {
            return true;
        }
        // Carried over the re-deal, alone among everything a session holds.
        // The rest is what the setting is supposed to throw away; this is not
        // a fact about the run but about who is running it, and a run that
        // forgot it belonged to a multiworld would start quietly handing
        // itself its own items. A client applies the settings the server sent
        // it *after* connecting, so this is the ordinary path rather than a
        // corner of one.
        let remote = self.remote;
        *self = Session::set_up(self.seed, wanted);
        self.remote = remote;
        true
    }

    /// How many settings there are, for a front end walking the table.
    pub fn option_count(&self) -> usize {
        SETTINGS.len()
    }

    /// The settings table as text, one line per setting, for a front end to
    /// build a screen out of without knowing what is in it.
    ///
    /// Tab separated: key, label, the sentence about it, `range` or `choice`,
    /// the default, then the two bounds for a range or `value=label` for each
    /// of a choice's values. The engine writes it for the same reason it
    /// writes the item names: a screen that knew the settings would need
    /// editing every time one was added, and would drift when somebody forgot.
    pub fn option_table(&self) -> &[u8] {
        &self.option_table_blob
    }

    /// One step along a setting, which is the engine's business rather than
    /// the screen's: a range stops at its ends and a choice goes round.
    pub fn step_option(&self, at: usize, by: i32) -> u32 {
        let Some(setting) = SETTINGS.get(at) else { return 0 };
        setting.step(self.options.get(at).unwrap_or(setting.default), by)
    }

    pub fn level_count(&self) -> usize {
        self.levels.len()
    }

    pub fn index(&self) -> usize {
        self.index
    }

    /// How many levels the player may pick from, counting from the first.
    ///
    /// Two different answers, because there are two ways to open the ladder. A
    /// run opening it by clearing keeps the count as it goes and this reports
    /// it. A run opening it by item does not keep a count at all: what it
    /// holds is the answer, and one more level is open for each Progressive
    /// Level Unlock it has been handed. Worked out rather than recorded so the
    /// two can never disagree, the way [`Session::best_tier`] is read off the
    /// checked locations rather than kept alongside them.
    pub fn unlocked(&self) -> usize {
        if self.options.progressive_levels == 0 {
            return self.unlocked;
        }
        let held = self.inventory.count(Item::LevelUnlock) as usize;
        (1 + held).min(self.levels.len())
    }

    pub fn level_name(&self) -> &[u8] {
        &self.name_buf
    }

    /// Every level's name, newline separated, so a front end can build a level
    /// picker without a call per entry.
    pub fn level_names(&self) -> &[u8] {
        &self.names_blob
    }

    /// Every item's name, in the order [`items`] gives them.
    ///
    /// The engine owns these because they are the same strings a tracker and a
    /// spoiler log will show. A front end that built its own would drift from
    /// them the first time either side was edited, and the symptom would be a
    /// player's feed disagreeing with their tracker.
    pub fn item_names(&self) -> &[u8] {
        &self.item_names_blob
    }

    /// What the item at `index` in that same list counts as, which is what
    /// colors its name in the feed.
    ///
    /// Filler for an index off the end, because that is the answer that claims
    /// the least about an item this engine does not have.
    pub fn item_class(&self, index: usize) -> Class {
        self.item_at(index).map_or(Class::Filler, |item| item.class())
    }

    /// The item at `index` in that same list, or `None` for an index off the
    /// end. What the page asks when it needs to do something with an item
    /// rather than just print its name: playing a noise's sound, for one.
    pub fn item_at(&self, index: usize) -> Option<Item> {
        items(self.levels.len()).get(index).copied()
    }

    /// Where the item with this number sits in that list.
    ///
    /// The other direction, for the one place that has a number rather than an
    /// index: a multiworld's own announcement of an item says which item by
    /// id, and the page wants to know the same things about it that it knows
    /// about a find of its own. `None` for a number this game has no item for,
    /// which is the ordinary case rather than an error: a room is full of other
    /// worlds' numbers.
    pub fn item_index_of_id(&self, id: u32) -> Option<usize> {
        Item::from_id(id).and_then(|item| item_index(item, self.levels.len()))
    }

    /// Every location's name, in the order [`locations`] gives them.
    pub fn location_names(&self) -> &[u8] {
        &self.location_names_blob
    }

    /// Switches to a level the player has unlocked. Returns false for one they
    /// have not, or for an index off the end of the ladder.
    pub fn load(&mut self, index: usize) -> bool {
        if index >= self.levels.len() || index >= self.unlocked() {
            return false;
        }
        self.index = index;
        self.deal_level();
        true
    }

    /// Moves on after a win. Returns false when the ladder is finished, and
    /// also when the next level is not open: a run unlocking by item can beat
    /// a level and have nowhere to go until one turns up.
    ///
    /// Nothing crosses the ABI for this any more. The panel at the end of a
    /// level stopped offering to go on, because with the ladder opening by
    /// item there is not always an onward to offer and the level select is
    /// where that question belongs. Kept because the ladder is a ladder and
    /// "the next one" is a thing to be able to ask for; `tg_load_level` is
    /// what the page uses.
    pub fn next_level(&mut self) -> bool {
        let next = self.index + 1;
        if next >= self.levels.len() {
            return false;
        }
        // Only the count a clear keeps. A run opening the ladder by item
        // ignores this, and `load` will refuse the level it has not been
        // handed.
        self.unlocked = self.unlocked.max(next + 1);
        self.load(next)
    }

    /// Restores how far a returning player had got. Clamped to the ladder, and
    /// never used to lock something already unlocked this run.
    ///
    /// A run opening the ladder by item writes this down and then ignores it
    /// on the way back in: the unlocks come back with the checked locations,
    /// and what the run holds is the answer. A save that claimed more levels
    /// than its items account for cannot open them.
    pub fn set_unlocked(&mut self, count: usize) {
        self.unlocked = self.unlocked.max(count.clamp(1, self.levels.len()));
    }

    /// Plays the current level again on a freshly dealt board.
    ///
    /// Not [`Game::restart`], which replays the same deal: a player who asks
    /// for another go at a level they could not clear wants another board, not
    /// the one that just beat them.
    pub fn retry(&mut self) {
        self.deal_level();
    }

    /// Opens the current level on the next board the run has to give, under
    /// whatever the run holds by now.
    fn deal_level(&mut self) {
        let seed = self.deal.next_u64();
        let gems = self.ap_gems_for(self.index);
        self.game =
            open_level(self.index, &self.levels[self.index], &self.inventory, seed, gems);
        self.game.goal_hold_ms = self.goal_hold_ms;
        self.sync_name();
    }

    /// How many checks are still waiting in one level's gems, and how often
    /// one should fall in.
    fn ap_gems_for(&self, index: usize) -> ApGems {
        let per_level = ap_gems_per_level(self.levels.len(), &self.options);
        let taken = (0..per_level)
            .filter(|i| self.counts(Location::ApGem { level: index, index: *i }.id()))
            .count() as u32;
        ApGems { odds: self.options.ap_gem_odds, wanted: per_level - taken }
    }

    /// The level being played, as the ladder defines it.
    ///
    /// The ladder's own answer, not the narrowed copy the board is running:
    /// what is wanted from here is the level's design (its score tiers, say),
    /// which is the same whatever the run happens to hold.
    pub fn level(&self) -> &LevelSpec {
        &self.levels[self.index]
    }

    /// What the run may make. The front end shows it; the Archipelago layer
    /// will answer the same question from received items.
    pub fn inventory(&self) -> &Inventory {
        &self.inventory
    }

    /// Takes an item in from outside the ladder, which is how the multiworld
    /// will deliver. Returns whether it was new.
    ///
    /// It reaches the board in front of the player rather than waiting for the
    /// next deal: an unlock that arrives mid level should be usable in that
    /// level, which is what receiving it means.
    pub fn receive(&mut self, item: Item) -> bool {
        self.receive_from(item, None, true)
    }

    /// The same, by the item's number, which is how a multiworld names one.
    ///
    /// The mirror of [`Session::restore`], and deliberately the same three
    /// steps: read the number back into the thing it names, ask whether this
    /// ladder has such a thing at all, then act. Answers whether the run is
    /// better off for it, which is false for a number no item has, for an item
    /// this ladder is too short to hold, and for an unlock that had already
    /// arrived.
    ///
    /// The number is the engine's own, not Archipelago's. The offset between
    /// the two is [`crate::progression::AP_ID_BASE`] and taking it off is the
    /// caller's job, because the caller is the only part of this that ever
    /// sees a number of the other kind.
    ///
    /// The run's events are cleared first, so what this reports is what this
    /// call did. A whole list of items arrives as a run of these, and each has
    /// to be able to say what it alone was worth: without the clear, the tenth
    /// call would hand the page all ten again.
    pub fn receive_id(&mut self, id: u32) -> bool {
        self.take_id(id, true)
    }

    /// The same, without springing a trap.
    ///
    /// For the list a server resends every time it says hello, which is its
    /// record rather than news. A trap in it was sprung when it first arrived,
    /// and springing it again would shuffle the board of a player who did
    /// nothing but reload. The feed and the filler noises are built from live
    /// messages for the same reason.
    ///
    /// The item is still taken, so the tally stays the server's: only the
    /// effect is skipped.
    pub fn receive_id_quietly(&mut self, id: u32) -> bool {
        self.take_id(id, false)
    }

    fn take_id(&mut self, id: u32, spring: bool) -> bool {
        self.events.clear();
        let Some(item) = Item::from_id(id) else { return false };
        // An item for a level past the end of this ladder reads back cleanly
        // and belongs to nobody here. Refused rather than taken, because
        // `receive_from` has no way to name it: `item_index` is what an event
        // carries instead of the name, and its fallback would announce this as
        // whichever item happens to sit first in the table.
        if item_index(item, self.levels.len()).is_none() {
            return false;
        }
        self.receive_from(item, None, spring)
    }

    /// Empties what the run is holding, leaving what it has checked alone.
    ///
    /// For the one thing a multiworld says that nothing else does: *this is
    /// your whole inventory, forget what you thought you had*. Archipelago
    /// sends that on every reconnect, as a list starting from the beginning,
    /// and a run that added it to what it already held would double every
    /// item that stacks. Only the unlocks are safe to take twice; moves, level
    /// unlocks, bonus items and filler all pile up.
    ///
    /// So the sequence is this and then the whole list, and the alternative
    /// was a count of how many items had been applied, kept on the other side
    /// and kept correct across re-deals and reconnections. This needs nothing
    /// remembered, which is why it is this way round.
    ///
    /// The checks are deliberately untouched: they are the run's own record of
    /// where it has been, the server agrees with them, and they are what the
    /// level picker reads.
    ///
    /// Quiet, like [`Session::restore`]. Nothing is announced going out and
    /// the list coming back in says what the run holds now.
    pub fn forget_items(&mut self) {
        // Every way in from outside clears these first, so that what they hold
        // is what the call just did: `update` does it, `receive_id` does it,
        // and a forgetting that did not would report the last item received as
        // though losing it were news.
        self.events.clear();
        self.inventory = Inventory::empty();
        self.refresh_specials();
        // Deliberately after the inventory is emptied, so the level in play is
        // re-derived from a run holding nothing. What the player can see on the
        // counter is not taken back: `refresh_moves` only ever hands moves
        // over, and moves already spent are spent. The list that follows this
        // puts the budget back where it was.
        self.refresh_moves();
    }

    /// Hands the placement to a multiworld. See [`Session::remote`].
    ///
    /// Meant for the moment a run turns out to be a multiworld's rather than
    /// its own, which is after the session is already open: there is no
    /// connection to ask when a session starts.
    pub fn set_remote(&mut self, on: bool) {
        self.remote = on;
    }

    /// Whether a multiworld owns what the locations hold.
    pub fn remote(&self) -> bool {
        self.remote
    }

    /// Whether this run has finished the game.
    ///
    /// The run's own goal, whichever the setting picked, evaluated against
    /// what the run has reached. The very tree the apworld gates its
    /// completion on rather than a reading of it, so a solo run and a
    /// multiworld cannot disagree about when a player is done.
    pub fn goal_met(&self) -> bool {
        goal(self.levels.len()).met(&self.inventory, &self.reached(), &self.options)
    }

    /// Everywhere this run has got to, in the form the rules ask for it.
    ///
    /// Built from the checked ids rather than kept alongside them, for the
    /// reason [`Session::best_tier`] is: two records of one fact drift.
    fn reached(&self) -> Reached {
        let mut reached = Reached::none(self.levels.len());
        for id in self.progress() {
            if let Some(location) = Location::from_id(*id) {
                reached.add(location);
            }
        }
        reached
    }

    /// The same, saying where it came from so the announcement can too.
    ///
    /// `None` is an item that came from no location on this board, which is
    /// what a multiworld handing one over looks like.
    ///
    /// `spring` is whether a trap in it goes off. See
    /// [`Session::receive_id_quietly`].
    fn receive_from(&mut self, item: Item, from: Option<Location>, spring: bool) -> bool {
        let is_new = self.inventory.receive(item);
        if is_new {
            self.refresh_specials();
            self.refresh_moves();
            // A trap is the one item that does something rather than being
            // held, so it is sprung here, where the run finds out about it.
            // `spring_shuffle` only arms a flag; the board takes it when it is
            // next idle, so this is safe to call at any moment including mid
            // cascade.
            if spring {
                self.spring(item);
            }
            let levels = self.levels.len();
            let at = from
                .and_then(|location| location_index(location, levels))
                .map_or(NO_LOCATION, |index| index as u16);
            let which = item_index(item, levels).unwrap_or(0) as u16;
            self.events.push(Event::about_item(EV_ITEM, at, which));
        }
        is_new
    }

    /// Everything that happened to the run during the last call, which the ABI
    /// packs alongside the board's own events.
    pub fn events(&self) -> &[Event] {
        &self.events
    }

    /// Re-derives what the board in play may make, from the level's own answer
    /// and what the run holds now.
    ///
    /// Reading it back from the level rather than narrowing the live rules
    /// again is the whole of it. Those have already been cut down once, and
    /// intersecting them with a larger inventory can only ever take more away:
    /// an item would arrive and change nothing.
    fn refresh_specials(&mut self) {
        let mut spec = self.levels[self.index].clone();
        self.inventory.apply(self.index, &mut spec);
        self.game.spec.rules.specials = spec.rules.specials;
    }

    /// Does whatever a trap does, and nothing for anything else.
    ///
    /// The seam between an item arriving and the board changing. Every other
    /// kind of item is answered by the inventory alone and then read back off
    /// it by [`Session::refresh_specials`] and friends; a trap has nothing to
    /// read back, so this is where it happens.
    ///
    /// One match on the trap kind rather than a method on [`Trap`], because
    /// what a trap does is the game's business and `progression.rs` deals in
    /// what a run holds. A trap that knew how to shuffle a board would put the
    /// board's rules in the item table.
    fn spring(&mut self, item: Item) {
        if let Item::Trap(kind) = item {
            match kind {
                Trap::Shuffle => self.game.spring_shuffle(),
                Trap::RemoveSpecials => self.game.spring_remove_specials(),
                Trap::Slow => self.game.spring_slow(),
            }
        }
    }

    /// Re-derives the level's move budget, handing the player the difference.
    ///
    /// A moves item that arrives during a level is worth its moves in that
    /// level, so what it adds goes on the counter in front of the player as
    /// well as on the budget. Anything already spent stays spent.
    fn refresh_moves(&mut self) {
        let mut spec = self.levels[self.index].clone();
        self.inventory.apply(self.index, &mut spec);
        let extra = spec.moves.saturating_sub(self.game.spec.moves);
        self.game.spec.moves = spec.moves;
        self.game.moves_left += extra;
    }

    /// Takes whatever is at a location, once and once only.
    ///
    /// Has to run every frame a board sits won and every frame a chain stands
    /// at its longest, so the record of what has been checked is what keeps it
    /// honest rather than the caller being careful.
    fn check(&mut self, location: Location) {
        let id = location.id();
        if self.earned.contains(&id) {
            return;
        }
        self.earned.push(id);
        let collected = self.checked.contains(&id);
        if collected && !self.earned_only() {
            return;
        }
        if collected {
            // The room had checked it already, so the server hears nothing new
            // and the player would see nothing happen without this.
            if let Some(at) = location_index(location, self.levels.len()) {
                self.events.push(Event::about_item(EV_EARNED, at as u16, 0));
            }
        } else {
            self.checked.push(id);
        }
        if matches!(location, Location::LevelClear(_)) {
            self.open_through_clears();
        }
        if let Some(item) = self.holds(location) {
            self.receive_from(item, Some(location), true);
        }
    }

    /// Whether only what the player earned counts as progress: a multiworld
    /// run with `earned_progress_only` on. Solo has nothing but earned checks.
    pub fn earned_only(&self) -> bool {
        self.remote && self.options.earned_progress_only == 1
    }

    /// The locations that count as progress: what was earned, or everything
    /// checked. See [`Session::earned_only`].
    fn progress(&self) -> &[u32] {
        if self.earned_only() {
            &self.earned
        } else {
            &self.checked
        }
    }

    fn counts(&self, id: u32) -> bool {
        self.progress().contains(&id)
    }

    /// Which locations this run took by playing, for the room to keep.
    pub fn earned(&self) -> &[u32] {
        &self.earned
    }

    /// Hands back a location the player earned before, as the room kept it.
    ///
    /// Quiet, like [`Session::restore`]. Also counts as checked, since it was.
    pub fn restore_earned(&mut self, id: u32) {
        let Some(location) = Location::from_id(id) else { return };
        if location_index(location, self.levels.len()).is_none() || self.earned.contains(&id) {
            return;
        }
        self.restore(id);
        self.earned.push(id);
        if matches!(location, Location::LevelClear(_)) {
            self.open_through_clears();
        }
    }

    /// Opens the ladder as far as the levels cleared in a row reach.
    ///
    /// Where the ladder opens by clearing, what opens a level is the clear
    /// below it and the whole run of clears below that. A clear on its own,
    /// with a gap under it, opens nothing: a multiworld's `!collect` checks
    /// the locations holding that player's own items and leaves the rest, so
    /// the clear for a level nobody has played can arrive at any time, and a
    /// ladder that opened from it would hand over everything beneath it as
    /// well.
    ///
    /// What such a clear does instead is wait. Once the player's own clears
    /// reach it, the run opens past it in one step and they skip whatever the
    /// room cleared for them.
    ///
    /// Only ever raises, like everything else that moves this count, and a run
    /// opening the ladder by item ignores the whole of it: see
    /// [`Session::unlocked`].
    fn open_through_clears(&mut self) {
        let mut depth = 0;
        while depth < self.levels.len() && self.counts(Location::LevelClear(depth).id()) {
            depth += 1;
        }
        self.unlocked = self.unlocked.max((depth + 1).min(self.levels.len()));
    }

    /// Which locations this run has checked, for writing down.
    pub fn checked(&self) -> &[u32] {
        &self.checked
    }

    /// What one location is holding in this run. Another run holding a
    /// different seed will have something else there.
    ///
    /// Nothing, always, once a multiworld owns the placement. That single
    /// answer is the whole of what changes under Archipelago: checking a
    /// location still records the check, and finds nothing in it to pay out,
    /// because what was there is somebody else's to send. See
    /// [`Session::remote`].
    pub fn holds(&self, location: Location) -> Option<Item> {
        if self.remote {
            return None;
        }
        location_index(location, self.levels.len()).and_then(|at| self.placement[at])
    }

    /// How well the level at `index` has been beaten, at best.
    ///
    /// Read back off the checked locations, so what the level select shows and
    /// what the run has actually found cannot drift apart.
    /// Spends one of the things the run is carrying, reporting whether it
    /// happened.
    ///
    /// The board is asked first and the item is taken out only if the board
    /// took it, so a tap that could do nothing costs nothing: an aimed one
    /// pointed at a cell it cannot work on, or any of them while the board is
    /// busy, is refused with the inventory untouched.
    pub fn use_consumable(&mut self, kind: Consumable, target: Option<Pos>) -> bool {
        if self.inventory.consumables(kind) == 0 {
            return false;
        }
        if !self.game.use_consumable(kind, target) {
            return false;
        }
        self.inventory.spend(kind);
        true
    }

    /// How many of one thing the run is carrying.
    pub fn consumables(&self, kind: Consumable) -> u32 {
        self.inventory.consumables(kind)
    }

    /// Hands a count back to a run being rebuilt from a save. See
    /// [`Inventory::restore_consumables`] on why this sets rather than raises.
    pub fn restore_consumables(&mut self, kind: Consumable, held: u32) {
        self.inventory.restore_consumables(kind, held);
    }

    /// How long a beaten level holds still before its flourish starts, so the
    /// goals can be seen reaching their totals. See [`Phase::Tallying`].
    ///
    /// Takes effect on the level in play as well as every one dealt after it,
    /// because the page sets it once at startup and a level is already open by
    /// then.
    pub fn set_goal_hold(&mut self, ms: f32) {
        self.goal_hold_ms = if ms.is_finite() && ms > 0.0 { ms } else { 0.0 };
        self.game.goal_hold_ms = self.goal_hold_ms;
    }

    /// The best score this run has beaten the level at `index` with, or 0 if
    /// it never has. See [`Session::best_scores`].
    pub fn best_score(&self, index: usize) -> u64 {
        self.best_scores.get(index).copied().unwrap_or(0)
    }

    /// Hands a best score back to a run being rebuilt from a save.
    ///
    /// Only ever upward, the way the live one moves: a save cannot take away
    /// something this run has already beaten a level with, and restoring the
    /// same save twice cannot lower it.
    pub fn restore_best_score(&mut self, index: usize, score: u64) {
        if let Some(best) = self.best_scores.get_mut(index) {
            *best = (*best).max(score);
        }
    }

    /// How many of the Archipelago gems on the level at `index` this run has
    /// already taken.
    ///
    /// Read off the checked locations the way [`Session::best_tier`] is, so
    /// what a tracker shows and what the run has found cannot drift apart.
    pub fn gems_found(&self, index: usize) -> u32 {
        self.progress()
            .iter()
            .filter_map(|id| Location::from_id(*id))
            .filter(|at| matches!(at, Location::ApGem { level, .. } if *level == index))
            .count() as u32
    }

    /// How many Archipelago gems every level of this run carries.
    ///
    /// One number for the whole ladder, because that is how a run is set up:
    /// see [`ap_gems_per_level`]. Zero is a real answer, for a run whose pool
    /// is small enough not to need any.
    pub fn gems_per_level(&self) -> u32 {
        ap_gems_per_level(self.levels.len(), &self.options)
    }

    /// How many of the level's moves upgrades this run is holding.
    pub fn moves_found(&self, index: usize) -> u32 {
        self.inventory.moves_found(index)
    }

    /// How many there are to find for that level.
    ///
    /// Counted out of the pool rather than answered with one, because the pool
    /// is where it is decided, and it is what changes when the upgrade becomes
    /// progressive.
    pub fn moves_total(&self, index: usize) -> u32 {
        item_pool(self.levels.len(), self.seed, &self.options)
            .iter()
            .filter(|item| matches!(item, Item::Moves { level } if *level == index))
            .count() as u32
    }

    /// The best of the level's three marks this run has taken.
    ///
    /// The best one *taken*, which is not the same as the best one earned: see
    /// [`Session::marks_taken`] for why the lower marks cannot be read off
    /// this one.
    pub fn best_tier(&self, index: usize) -> Tier {
        let reached = |at: Location| self.counts(at.id());
        if reached(Location::LevelGold(index)) {
            Tier::Gold
        } else if reached(Location::LevelSilver(index)) {
            Tier::Silver
        } else if reached(Location::LevelClear(index)) {
            Tier::Clear
        } else {
            Tier::None
        }
    }

    /// Which of the level's three marks this run has taken, as bits: 1 for the
    /// clear, 2 for silver, 4 for gold.
    ///
    /// Three questions rather than one, because the three are only a ladder
    /// while a player is climbing it. A multiworld's `!collect` checks the
    /// locations holding that player's own items and leaves the rest, so a
    /// level can come back with its gold taken, its silver not, and never
    /// having been beaten at all. Anything that says which marks a level has
    /// must ask one at a time; anything reading them off the best one says a
    /// player cleared a level they have not played.
    pub fn marks_taken(&self, index: usize) -> u32 {
        let taken = |at: Location| u32::from(self.counts(at.id()));
        taken(Location::LevelClear(index))
            | taken(Location::LevelSilver(index)) << 1
            | taken(Location::LevelGold(index)) << 2
    }

    /// Hands a run back a location it had already checked, rebuilding what it
    /// was worth without announcing it again.
    ///
    /// The quiet half of [`Session::check`]: restoring a save should leave the
    /// run holding what it held, not replay every item it ever found through
    /// the feed. Unknown ids are ignored, which is what a save written by a
    /// later version looks like from here.
    pub fn restore(&mut self, id: u32) {
        let Some(location) = Location::from_id(id) else { return };
        // Whether this ladder actually has that location, asked of the one
        // function that knows. What stood here was a kind-by-kind bounds
        // check, a third copy of the same question, and it went stale the
        // moment a new kind of location was added: an id far past the end of
        // the table read back as a gem on level six hundred and was believed.
        if location_index(location, self.levels.len()).is_none() {
            return;
        }
        if self.checked.contains(&id) {
            return;
        }
        self.checked.push(id);
        // What those clears opened, where the ladder opens by clearing. A solo
        // save carries the count beside its checks; a room sends the checks
        // alone, because they already say it, so this is the only thing that
        // can reopen the ladder on the way back into a multiworld.
        //
        // Read off the whole run of them rather than off this one, so a list
        // arriving out of order lands the same whatever order it comes in, and
        // so a clear with a gap under it opens nothing. See
        // [`Session::open_through_clears`].
        if matches!(location, Location::LevelClear(_)) {
            self.open_through_clears();
        }
        if let Some(item) = self.holds(location) {
            self.inventory.receive(item);
        }
        self.refresh_specials();
        self.refresh_moves();
    }

    /// Checks whatever the board has earned this frame.
    ///
    /// From the moment the level is cleared, not from the moment it is over.
    /// The flourish in between is still play: the score climbs all the way
    /// through it, so a mark can be crossed in there, and an unlock that
    /// crossing it pays for is a special the rest of the flourish can mint.
    /// Waiting for the board to stop would hand it over after the one thing it
    /// could have changed. The score only ever climbs, so checking every frame
    /// reaches the same marks in the end and reaches them sooner.
    ///
    /// This is how the multiworld behaves too, which is the reason it has to
    /// be how this does: items arrive from other worlds whenever they arrive,
    /// and one that lands during the flourish should land on the board in
    /// front of the player rather than after it.
    fn check_reached(&mut self) {
        if self.game.cleared() {
            self.check(Location::LevelClear(self.index));
            let (silver, gold) = (self.levels[self.index].silver, self.levels[self.index].gold);
            let score = self.game.progress.score;
            // Taken every frame alongside the marks, and for the same reason:
            // the score is still climbing through the flourish, so the number
            // a beaten level ends on is not the one it was cleared with.
            let best = &mut self.best_scores[self.index];
            *best = (*best).max(score);
            if silver > 0 && score >= silver {
                self.check(Location::LevelSilver(self.index));
            }
            if gold > 0 && score >= gold {
                self.check(Location::LevelGold(self.index));
            }
        }
        // A chain that got to five got to two, three and four on the way.
        let reached = self.game.cascade().min(LONGEST_CHAIN);
        for length in SHORTEST_CHAIN..=reached {
            self.check(Location::Chain(length));
        }
        // A match does not work that way: each size is its own shape, so a
        // five pays the five and nothing else. The board's number is the
        // player's own last swap, which is what these are about; a cascade
        // lining one up afterwards is the board's doing, not theirs.
        let lined_up = self.game.swap_match();
        if (SHORTEST_MATCH..=LONGEST_MATCH).contains(&lined_up) {
            self.check(Location::Match(lined_up));
        }
        for _ in 0..self.game.events().iter().filter(|e| e.kind == EV_AP_CLEAR).count() {
            self.check_next_ap_gem();
        }
    }

    /// Checks the next Archipelago gem in this level's sequence.
    ///
    /// Which gem was collected on the board says nothing about which check it
    /// pays: they go in order, and the order belongs to the run rather than to
    /// the playthrough. Coming back to a level whose first two gems are
    /// already checked and clearing one there takes the third, not the first.
    ///
    /// Nothing happens once the level's run is exhausted. A run asking for one
    /// gem a level has one check there however many gems it goes on to clear,
    /// which is what keeps the pool and the locations agreeing.
    fn check_next_ap_gem(&mut self) {
        let gems = ap_gems_per_level(self.levels.len(), &self.options);
        for index in 0..gems {
            let at = Location::ApGem { level: self.index, index };
            if !self.counts(at.id()) {
                self.check(at);
                return;
            }
        }
    }

    pub fn update(&mut self, dt_ms: f32) {
        // Cleared here rather than drained by the reader, to match how the
        // board reports: everything raised during this call, and nothing else.
        self.events.clear();
        self.game.update(dt_ms);
        if self.game.status() == Status::Won {
            // What clearing a level opens. A run unlocking by item reads none
            // of this: see `unlocked`.
            self.unlocked = self.unlocked.max((self.index + 2).min(self.levels.len()));
        }
        self.check_reached();
    }

    pub fn game_mut(&mut self) -> &mut Game {
        &mut self.game
    }

    fn sync_name(&mut self) {
        self.name_buf.clear();
        self.name_buf.extend_from_slice(self.levels[self.index].name.as_bytes());
    }
}

/// Opens a level narrowed to what the run may actually do.
///
/// The one place a [`Game`] is built from a [`LevelSpec`], so there is nowhere
/// for a level to be started with more than the run has earned.
fn open_level(
    index: usize,
    spec: &LevelSpec,
    inventory: &Inventory,
    seed: u64,
    gems: ApGems,
) -> Game {
    let mut spec = spec.clone();
    inventory.apply(index, &mut spec);
    spec.rules.ap_gem_odds = gems.odds;
    let mut game = Game::new(spec, seed);
    game.ap_gems_wanted = gems.wanted;
    game
}

/// What a level should do about Archipelago gems: how often one falls in, and
/// how many checks are still waiting in them here.
///
/// Worked out from the run's options and from what it has already checked, so
/// coming back to a level whose gems are all taken deals a board with none,
/// and coming back partway through deals one with the rest still to find.
#[derive(Clone, Copy)]
struct ApGems {
    odds: u32,
    wanted: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{Gem, Pos, Special};
    use crate::game::Phase;
    use crate::options::{setting_index, Goal, PROGRESSIVE_LEVELS};
    use crate::progression::{Noise, CONSUMABLES, NOISES, TRAPS};
    use crate::level::Objective;
    use crate::rules::SpecialSet;

    /// Wins the level in front of the session without playing it properly.
    ///
    /// The score is put out of reach and then the board is nudged until it
    /// ends, because what these tests are about is what a clear leads to, not
    /// whether the level is beatable.
    /// A run whose ladder opens by clearing, which is not what a fresh one
    /// does any more.
    ///
    /// Most of what follows is about something other than the ladder and wants
    /// one it can simply walk up: a test that stops at the second level
    /// because it has not been handed an item is a test about the wrong thing.
    /// The two ways the ladder opens are checked on their own, in
    /// `a_ladder_that_opens_by_item_does_not_open_by_clearing` and its pair.
    fn climbing(seed: u64) -> Session {
        Session::set_up(seed, Options { progressive_levels: 0, ..Options::default() })
    }

    #[test]
    fn restored_clears_open_the_ladder_they_opened() {
        // What a multiworld hands back on the way in: the checked locations,
        // and nothing else. A solo save carries the unlocked count beside
        // them and writes it with `set_unlocked`; a room has no such field and
        // never will, because the locations already say it.
        //
        // So with the ladder opening by clears rather than by items, this is
        // the only thing that can reopen it, and without it a player who had
        // climbed to level five came back to a ladder closed at one.
        //
        // With every check counting, the way a generator 1 seed plays.
        let mut session = Session::set_up(
            3,
            Options { progressive_levels: 0, earned_progress_only: 0, ..Options::default() },
        );
        session.set_remote(true);
        assert_eq!(session.unlocked(), 1, "a fresh run starts somewhere other than the first level");

        session.restore(Location::LevelClear(0).id());
        assert_eq!(session.unlocked(), 2, "clearing the first level opened nothing");

        // A clear with a gap under it, which is what a collected multiworld
        // hands over: it checks the locations holding this player's own items
        // and leaves the rest. Nothing opens from it, here or two levels
        // further up, because nobody has played what is under them.
        session.restore(Location::LevelClear(4).id());
        session.restore(Location::LevelClear(2).id());
        assert_eq!(session.unlocked(), 2, "a clear with a gap under it opened the ladder anyway");

        // Filling the gap opens the lot in one step, collected levels and all:
        // this is the moment the run's own clears reach what the room cleared
        // for it, and from here the player may skip those.
        session.restore(Location::LevelClear(1).id());
        assert_eq!(session.unlocked(), 4, "the run of clears did not open the level past it");
        session.restore(Location::LevelClear(3).id());
        assert_eq!(session.unlocked(), 6, "the ladder stopped short of the collected clears");

        // Out of order throughout, which is how a room's list arrives: a set
        // of what has been checked rather than a history of when. And it never
        // closes anything, because this only ever raises.
        session.restore(Location::LevelClear(0).id());
        assert_eq!(session.unlocked(), 6, "a clear arriving twice shut the ladder back down");
    }

    #[test]
    fn beating_the_level_under_a_collected_run_skips_it() {
        // The other half of the rule above, and the half a player actually
        // meets: the levels a room cleared for them sit there shut until
        // their own climbing reaches the bottom of that run, and then the
        // ladder opens past the whole of it at once.
        //
        // Through a real win rather than a restored clear, because the two
        // arrive by different doors: a clear checked by playing goes through
        // `check`, and one handed back goes through `restore`.
        let mut session = climbing(3);
        session.restore(Location::LevelClear(1).id());
        session.restore(Location::LevelClear(2).id());
        assert_eq!(session.unlocked(), 1, "clears for levels nobody has played opened the ladder");

        force_win_at(&mut session, 1_000);
        assert!(
            session.checked().contains(&Location::LevelClear(0).id()),
            "the level was won and its clear was never checked",
        );
        assert_eq!(
            session.unlocked(),
            4,
            "beating the level under a collected run opened only the next one",
        );
    }

    #[test]
    fn a_run_opening_by_item_reads_none_of_that() {
        // The other half of the same rule. Under progressive unlocks the
        // ladder is what the run holds, so a clear restored from a room must
        // not open a level the items have not paid for.
        let mut session =
            Session::set_up(3, Options { progressive_levels: 1, ..Options::default() });
        session.set_remote(true);
        session.restore(Location::LevelClear(4).id());
        assert_eq!(session.unlocked(), 1, "a restored clear opened a level no item had");
    }

    /// A multiworld run under `earned_progress_only`, on a ladder that opens
    /// by clearing so the ladder is something the checks can move.
    fn earning(seed: u64) -> Session {
        let mut session = climbing(seed);
        session.set_remote(true);
        assert!(session.earned_only(), "the setting is not on by default");
        session
    }

    /// Beats the level, keeping every event the run raised on the way.
    fn win_watching(session: &mut Session) -> Vec<Event> {
        let mut seen = Vec::new();
        while session.game().phase() != Phase::Finished {
            meet_everything_but_the_score(session.game_mut());
            session.game_mut().progress.score = 1_000;
            if let Some((a, b)) = first_move(session) {
                session.game_mut().try_swap(a, b);
            }
            session.update(16.0);
            seen.extend_from_slice(session.events());
        }
        seen
    }

    #[test]
    fn a_collected_location_is_not_progress() {
        let mut session = earning(3);
        let last = session.level_count() - 1;
        for level in 0..=last {
            session.restore(Location::LevelClear(level).id());
            session.restore(Location::LevelGold(level).id());
        }
        assert_eq!(session.unlocked(), 1, "collected clears opened the ladder");
        assert_eq!(session.marks_taken(0), 0, "a collected mark shows as taken");
        assert_eq!(session.best_tier(0), Tier::None, "a collected mark shows as taken");
        assert!(!session.goal_met(), "a collected ladder finished the game");

        // What the room kept of the player's own play counts as it always did.
        session.restore_earned(Location::LevelClear(0).id());
        assert_eq!(session.unlocked(), 2, "an earned clear opened nothing");
        assert_eq!(session.marks_taken(0), 1, "an earned clear does not show");
        for level in 1..=last {
            session.restore_earned(Location::LevelClear(level).id());
        }
        assert!(session.goal_met(), "every clear was earned and the run is not finished");
    }

    #[test]
    fn every_check_counts_with_the_setting_off() {
        // A generator 1 seed, or a player who turned it off.
        let mut session = Session::set_up(
            3,
            Options { progressive_levels: 0, earned_progress_only: 0, ..Options::default() },
        );
        session.set_remote(true);
        assert!(!session.earned_only());
        session.restore(Location::LevelClear(0).id());
        assert_eq!(session.unlocked(), 2, "a collected clear did not count with the setting off");
        assert_eq!(session.marks_taken(0), 1);
    }

    #[test]
    fn solo_counts_its_own_checks_whatever_the_setting() {
        // A solo save hands back its checks through `restore`, and every one of
        // them was earned: there is nobody else to have checked anything.
        let mut session = climbing(3);
        assert!(!session.earned_only(), "solo read the multiworld setting");
        session.restore(Location::LevelClear(0).id());
        assert_eq!(session.unlocked(), 2, "a solo save's clear did not open the ladder");
    }

    #[test]
    fn earning_a_collected_location_says_so() {
        let mut session = earning(3);
        let clear = Location::LevelClear(0);
        session.restore(clear.id());
        let seen = win_watching(&mut session);

        let at = location_index(clear, session.level_count()).unwrap() as u16;
        let earned: Vec<u16> = seen
            .iter()
            .filter(|e| e.kind == EV_EARNED)
            .map(|e| e.color as u16 | ((e.special as u16) << 8))
            .collect();
        assert!(earned.contains(&at), "earning a collected clear raised nothing: {earned:?}");
        assert_eq!(
            session.checked().iter().filter(|id| **id == clear.id()).count(),
            1,
            "the clear was checked a second time",
        );
        assert!(session.earned().contains(&clear.id()), "the clear was not recorded as earned");
        assert_eq!(session.unlocked(), 2, "earning the clear did not open the next level");
        assert_eq!(session.marks_taken(0) & 1, 1);

        // Anything earned that the room had not checked is an ordinary check,
        // and says nothing extra.
        let fresh: Vec<u16> = seen
            .iter()
            .filter(|e| e.kind == EV_EARNED)
            .map(|e| e.color as u16 | ((e.special as u16) << 8))
            .filter(|index| *index != at)
            .collect();
        assert!(fresh.is_empty(), "a location nobody had collected announced itself: {fresh:?}");
    }

    #[test]
    fn a_collected_gem_still_falls_until_it_is_earned() {
        let options = Options { ap_gems: 1, exclude_gold_and_silver: 0, ..Options::default() };
        let mut session = Session::set_up(7, options);
        session.set_remote(true);
        let gem = Location::ApGem { level: 0, index: 0 };
        session.restore(gem.id());
        session.retry();
        assert_eq!(session.game().ap_gems_wanted, 1, "a collected gem stopped falling");
        assert_eq!(session.gems_found(0), 0, "a collected gem counts as found");

        collect_one_gem(&mut session);
        assert!(session.earned().contains(&gem.id()), "taking the gem did not earn it");
        session.retry();
        assert_eq!(session.game().ap_gems_wanted, 0, "an earned gem is still falling");

        // With the setting off, collecting it is enough, as it always was.
        let mut counting = Session::set_up(7, Options { earned_progress_only: 0, ..options });
        counting.set_remote(true);
        counting.restore(gem.id());
        counting.retry();
        assert_eq!(counting.game().ap_gems_wanted, 0);
    }

    #[test]
    fn a_slow_trap_stretches_a_swap_and_then_runs_out() {
        use crate::game::{SLOW_TRAP_FACTOR, SLOW_TRAP_MS, SWAP_MS};
        let mut session = climbing(5);
        session.set_remote(true);
        session.update(16.0);

        // How many frames a swap takes at full speed, measured rather than
        // worked out, so this follows `SWAP_MS` rather than restating it.
        let frames_to_swap = |session: &mut Session| {
            let hint = session.game_mut().hint().expect("the board has a move on it");
            assert!(session.game_mut().try_swap(hint.0, hint.1), "the hinted swap was refused");
            let mut frames = 0;
            while matches!(session.game().phase(), crate::game::Phase::Swapping { .. }) {
                session.update(16.0);
                frames += 1;
                assert!(frames < 2_000, "the swap never finished");
            }
            frames
        };

        let quick = frames_to_swap(&mut session);
        assert!(quick > 1, "a swap that takes one frame cannot be seen to slow down");

        assert!(session.receive_id(Item::Trap(Trap::Slow).id()), "the trap was refused");
        session.update(16.0);
        assert!(session.game().slow_left_ms() > 0.0, "the trap did not start its clock");
        assert!(
            session.game().events().iter().any(|e| e.kind == crate::game::EV_SLOW),
            "the trap did not announce itself",
        );

        // Let the board settle from the first swap before timing the second.
        for _ in 0..200 {
            if matches!(session.game().phase(), crate::game::Phase::Idle) {
                break;
            }
            session.update(16.0);
        }
        let slow = frames_to_swap(&mut session);
        // Not exactly five times: the first and last frames of a phase are
        // partial, and the settle between swaps has eaten some of the clock.
        // What matters is that it is far longer, not that it is a precise
        // multiple of a frame count.
        assert!(
            slow as f32 > quick as f32 * (SLOW_TRAP_FACTOR - 2.0),
            "a swap took {slow} frames under the trap against {quick} without it, which is not \
             {SLOW_TRAP_FACTOR} times slower",
        );
        assert!(
            SWAP_MS * SLOW_TRAP_FACTOR < SLOW_TRAP_MS,
            "a swap under the trap lasts longer than the trap, so this cannot be measured",
        );

        // And it ends on its own, saying so.
        for _ in 0..4_000 {
            if session.game().slow_left_ms() <= 0.0 {
                break;
            }
            session.update(16.0);
        }
        assert_eq!(session.game().slow_left_ms(), 0.0, "the trap never ran out");
        let after = frames_to_swap(&mut session);
        assert!(
            after < slow,
            "a swap still took {after} frames after the trap ended, against {slow} during it",
        );
    }

    #[test]
    fn a_remove_specials_trap_takes_the_markings_and_spares_the_rocket() {
        use crate::board::{Gem, Special};
        let mut session = climbing(5);
        session.set_remote(true);
        session.update(16.0);

        // Put one of each on the board, so the trap has something to take and
        // something it must leave alone.
        let spots: Vec<_> = session.game().board.occupied().into_iter().take(5).collect();
        assert_eq!(spots.len(), 5, "the board is too small to set this up");
        let planted = [
            Special::LineH,
            Special::LineV,
            Special::Cross,
            Special::Rainbow,
            Special::Rocket,
        ];
        // Colors cycled through the level's own palette, so planting five in a
        // row does not itself make a match: a run of three needs three the
        // same, and no two of these neighbors share one.
        let palette: Vec<u8> = {
            let rules = session.game().rules().clone();
            let count = (rules.colors as usize).clamp(1, crate::rules::MAX_COLORS);
            rules.palette[..count].to_vec()
        };
        for (at, (p, special)) in spots.iter().zip(planted).enumerate() {
            let color = if special == Special::Rainbow {
                crate::board::NO_COLOR
            } else {
                palette[at % palette.len()]
            };
            session.game_mut().board.set_gem(*p, Some(Gem { color, special }));
        }
        // The precondition, so what the check at the end proves is that the
        // trap made no match rather than that this setup happened to be clean.
        assert!(
            crate::matching::find_matches(&session.game().board, session.game().rules())
                .is_empty(),
            "the setup put a match on the board before the trap ran",
        );

        assert!(session.receive_id(Item::Trap(Trap::RemoveSpecials).id()), "the trap was refused");
        assert!(session.game().strip_armed(), "receiving the trap armed nothing");
        session.update(16.0);
        assert!(!session.game().strip_armed(), "the trap stayed armed after being taken");

        let left: Vec<Special> =
            spots.iter().map(|p| session.game().board.gem(*p).unwrap().special).collect();
        assert_eq!(
            left,
            vec![
                Special::None,
                Special::None,
                Special::None,
                Special::None,
                // Already on its way, and its window is a moment.
                Special::Rocket,
            ],
            "the trap took the wrong set",
        );
        // Four taken, which is what the page is told.
        assert!(
            session
                .game()
                .events()
                .iter()
                .any(|e| e.kind == crate::game::EV_SPECIALS_LOST && e.value == 4),
            "the trap did not say how many it took",
        );
        // The rainbow had no color and now has one, so it is the only part of
        // this that could set off a clear. A trap that handed out a free
        // cascade would be a present.
        assert!(
            crate::matching::find_matches(
                &session.game().board,
                session.game().rules(),
            )
            .is_empty(),
            "stripping the board left a match on it",
        );
    }

    #[test]
    fn a_stripped_rainbow_does_not_complete_a_match_it_could_avoid() {
        // The rainbow is the only part of this trap that can set off a clear:
        // it has no color, so it has to be given one. Put it at the end of a
        // pair and the obvious color is the one that must not be chosen.
        use crate::board::{Gem, Special};
        use crate::board::Pos;
        let mut session = climbing(5);
        session.set_remote(true);
        session.update(16.0);

        let rules = session.game().rules().clone();
        let count = (rules.colors as usize).clamp(1, crate::rules::MAX_COLORS);
        let palette = &rules.palette[..count];
        assert!(palette.len() > 2, "a level dealing two colors cannot dodge anything");

        // Three in a row that all hold a gem.
        let (rows, cols) = (rules.rows, rules.cols);
        let trio = (0..rows)
            .flat_map(|r| (0..cols.saturating_sub(2)).map(move |c| (r, c)))
            .find(|(r, c)| {
                (0..3).all(|d| session.game().board.gem(Pos::new(*r, *c + d)).is_some())
            })
            .expect("no three adjacent gems anywhere on the board");
        let (r, c) = trio;

        session.game_mut().board.set_gem(Pos::new(r, c), Some(Gem::plain(palette[0])));
        session.game_mut().board.set_gem(Pos::new(r, c + 1), Some(Gem::plain(palette[0])));
        session.game_mut().board.set_gem(
            Pos::new(r, c + 2),
            Some(Gem { color: crate::board::NO_COLOR, special: Special::Rainbow }),
        );
        assert!(
            crate::matching::find_matches(&session.game().board, session.game().rules())
                .is_empty(),
            "two of a color is not a match, so this setup should be clean",
        );

        assert!(session.receive_id(Item::Trap(Trap::RemoveSpecials).id()));
        session.update(16.0);

        let filled = session.game().board.gem(Pos::new(r, c + 2)).unwrap();
        assert_eq!(filled.special, Special::None, "the rainbow survived the trap");
        assert_ne!(
            filled.color, palette[0],
            "the rainbow took the one color that completes the pair beside it",
        );
        assert!(
            crate::matching::find_matches(&session.game().board, session.game().rules())
                .is_empty(),
            "the trap handed the player a free clear",
        );
    }

    #[test]
    fn a_remove_specials_trap_on_a_bare_board_says_nothing() {
        // Nothing to take is not an event. The feed still tells the player the
        // item arrived; the board has no business claiming something happened.
        let mut session = climbing(5);
        session.set_remote(true);
        session.update(16.0);
        assert!(session.receive_id(Item::Trap(Trap::RemoveSpecials).id()));
        session.update(16.0);
        assert!(
            !session
                .game()
                .events()
                .iter()
                .any(|e| e.kind == crate::game::EV_SPECIALS_LOST),
            "a trap that took nothing announced that it had",
        );
    }

    #[test]
    fn a_shuffle_trap_rearranges_the_board_once_it_is_idle() {
        // The whole of what makes a trap a trap rather than a name in a feed:
        // it has to reach the board the player is looking at.
        let mut session = climbing(9);
        session.set_remote(true);
        // Settled, so the board is idle and nothing is mid-cascade.
        session.update(16.0);
        let before: Vec<u8> = session.game().cells_bytes().to_vec();

        assert!(session.receive_id(Item::Trap(Trap::Shuffle).id()), "the trap was refused");
        assert!(session.game().shuffle_armed(), "receiving the trap armed nothing");
        // Not yet: the board is rearranged by the update that takes the flag,
        // because the event announcing it has to be raised inside one.
        assert_eq!(session.game().cells_bytes(), &before[..], "the board moved before a frame ran");

        session.update(16.0);
        assert!(!session.game().shuffle_armed(), "the trap stayed armed after being taken");
        // The board's own stream, not the session's: the two are separate and
        // the ABI packs them together. A shuffle is something the board did.
        assert!(
            session.game().events().iter().any(|e| e.kind == crate::game::EV_SHUFFLE),
            "the shuffle was not announced, so the page would hear no sound",
        );
        // Run the shuffle out. The gems are not moved until the phase ends,
        // which is the whole point of the phase: the player watches the board
        // churn and then sees where everything landed. Driven until the board
        // is idle rather than for a fixed number of frames, so a change to
        // `SHUFFLE_MS` does not quietly turn this test into one that asserts
        // the board was still mid-shuffle.
        for _ in 0..200 {
            if matches!(session.game().phase(), crate::game::Phase::Idle) {
                break;
            }
            session.update(16.0);
        }
        assert_ne!(
            session.game().cells_bytes(),
            &before[..],
            "the board came out of the shuffle exactly as it went in",
        );
    }

    #[test]
    fn a_resent_trap_is_taken_without_going_off() {
        // What a reconnect is made of. The server's list is its whole record
        // of what it ever sent, so every trap in a player's history arrives
        // again: springing those would hand somebody who reloaded the page a
        // shuffled board, a stripped board and thirty seconds of treacle at
        // once, for doing nothing.
        let mut session = climbing(9);
        session.set_remote(true);
        session.update(16.0);
        let before: Vec<u8> = session.game().cells_bytes().to_vec();

        for trap in TRAPS {
            assert!(
                session.receive_id_quietly(Item::Trap(trap).id()),
                "{} was refused, so the run would be short an item it was sent",
                trap.name(),
            );
            // Still taken: the tally is the server's, and only the effect is
            // skipped.
            assert_eq!(
                session.inventory().count(Item::Trap(trap)),
                1,
                "{} was not counted, so the two sides disagree about what the run holds",
                trap.name(),
            );
        }

        assert!(!session.game().shuffle_armed(), "a resent Shuffle Trap armed itself");
        assert!(!session.game().strip_armed(), "a resent Remove Specials Trap armed itself");

        // Driven on, because none of the three does anything until an update
        // takes it: a flag that was never checked would pass the asserts above
        // and still shuffle the board a frame later.
        for _ in 0..200 {
            session.update(16.0);
        }
        assert_eq!(
            session.game().cells_bytes(),
            &before[..],
            "the board was rearranged by a trap the player had already been sent",
        );
        assert_eq!(session.game().slow_left_ms(), 0.0, "a resent Slow Trap slowed the board");
    }

    #[test]
    fn a_shuffle_trap_is_refused_where_shuffling_would_break_the_level() {
        // A level that says not to shuffle when stuck is one whose layout is
        // the puzzle. Rearranging it is not a trap that hurts, it is a trap
        // that throws the level away, so the item does nothing at all there.
        let mut session = climbing(11);
        session.set_remote(true);
        session.update(16.0);
        session.game_mut().spec.rules.shuffle_when_stuck = false;

        assert!(session.receive_id(Item::Trap(Trap::Shuffle).id()), "the item was refused");
        assert!(!session.game().shuffle_armed(), "a level that must not shuffle armed one anyway");
    }

    /// What an item event says, unpacked: which item, and where from.
    type Announced = (u16, u16);

    fn announced(events: &[Event]) -> Vec<Announced> {
        events
            .iter()
            .filter(|e| e.kind == EV_ITEM)
            .map(|e| (e.value, e.color as u16 | ((e.special as u16) << 8)))
            .collect()
    }

    /// The same, built from the item and location themselves, so a test can
    /// say what it expects in those terms rather than in numbers.
    fn says(item: Item, from: Option<Location>) -> Announced {
        let levels = levels().len();
        (
            item_index(item, levels).expect("the item is in the table") as u16,
            from.map_or(NO_LOCATION, |at| {
                location_index(at, levels).expect("the location is in the table") as u16
            }),
        )
    }

    /// Wins the level in front of the session without playing it properly,
    /// gathering whatever it announced along the way.
    ///
    /// The score is put out of reach and then the board is nudged until it
    /// ends, because what these tests are about is what a clear leads to, not
    /// whether the level is beatable. Events are collected as they go: the
    /// session clears them every frame, like the board does.
    /// Wins the level with the score held at exactly `score` the whole way.
    ///
    /// Pinned rather than set once, because the board keeps scoring as it
    /// settles and the flourish keeps scoring after that: a test about a
    /// score threshold would drift off its own number otherwise.
    fn force_win_at(session: &mut Session, score: u64) {
        while session.game().phase() != Phase::Finished {
            meet_everything_but_the_score(session.game_mut());
            session.game_mut().progress.score = score;
            if let Some((a, b)) = first_move(session) {
                session.game_mut().try_swap(a, b);
            }
            session.update(16.0);
        }
        assert_eq!(session.game().status(), Status::Won);
        assert_eq!(session.game().progress.score, score, "the score did not stay put");
    }

    /// A run whose opening level's clear holds one of the unlocks.
    ///
    /// Which item a location holds is the run's own business now, so a test
    /// about what finding an unlock does has to go looking for a run that
    /// finds one. Five unlocks are dealt among the eighteen places a run can
    /// reach holding nothing, so most seeds put one here and a handful is
    /// plenty to look through.
    fn run_finding_an_unlock() -> (Session, Special) {
        // On a ladder that opens by clearing, like its pair below. What the
        // opening clear pays is the whole point of both, and with the ladder
        // opening by item it mostly pays a level unlock: the fill puts those
        // in first, because everything waits on them.
        for seed in 0..64 {
            let session = climbing(seed);
            if let Some(Item::Unlock(special)) = session.holds(Location::LevelClear(0)) {
                return (session, special);
            }
        }
        panic!("no run in the first 64 seeds finds an unlock by clearing the opening level");
    }

    /// The other half: a run whose opening clear pays only moves.
    ///
    /// Anything that pins a score needs one. A run that finds an unlock by
    /// clearing can mint with it straight away, and the flourish then scores
    /// on top of whatever the score was pinned to.
    fn run_finding_no_unlock() -> Session {
        for seed in 0..64 {
            let session = climbing(seed);
            if let Some(Item::Moves { .. }) = session.holds(Location::LevelClear(0)) {
                return session;
            }
        }
        panic!("no run in the first 64 seeds pays only moves for the opening level");
    }

    /// The first legal move on the board, which is what these tests steer by.
    ///
    /// Not `hint`: that chooses at random from everything the board allows,
    /// so a test playing by it would be measuring the draw. What is wanted
    /// here is a bot that plays the same way every time.
    fn first_move(session: &mut Session) -> Option<(Pos, Pos)> {
        crate::matching::find_move(&session.game().board, session.game().rules())
    }

    /// Marks every objective but the score as met, wherever the level's goals
    /// are not about the score at all.
    ///
    /// A level ends when its objectives are met, and those are not all one
    /// kind: a score can be put out of reach with one assignment, but a color
    /// count, a board of jelly or a wall of brick cannot. These tests are
    /// about what a clear leads to rather than about whether a level is
    /// beatable, so the level is simply told it has been beaten.
    ///
    /// Re-applied every frame, because the board recounts what is left of
    /// itself as it settles.
    fn meet_everything_but_the_score(game: &mut Game) {
        for objective in game.objectives().to_vec() {
            match objective {
                Objective::Score(_) => {}
                Objective::Color { color, count } => {
                    if let Some(slot) = game.progress.cleared.get_mut(color as usize) {
                        *slot = (*slot).max(count);
                    }
                }
                Objective::Jelly => game.progress.jelly_left = 0,
                Objective::Brick => game.progress.brick_left = 0,
                Objective::Seal { color } => {
                    if let Some(slot) = game.progress.seals_now.get_mut(color as usize) {
                        *slot = 0;
                    }
                }
            }
        }
    }

    fn force_win(session: &mut Session) -> Vec<Announced> {
        let mut seen = Vec::new();
        session.game_mut().progress.score = 1_000_000;
        while session.game().phase() != Phase::Finished {
            meet_everything_but_the_score(session.game_mut());
            if let Some((a, b)) = first_move(session) {
                session.game_mut().try_swap(a, b);
            }
            session.update(16.0);
            seen.extend(announced(session.events()));
        }
        assert_eq!(session.game().status(), Status::Won);
        seen
    }

    #[test]
    fn a_new_run_plays_the_opener_as_plain_matching() {
        // The level itself offers everything now; holding none of the unlocks
        // is what makes the opening board leave nothing behind.
        let session = Session::new(7);
        assert_eq!(session.level_name(), b"First Light");
        assert!(
            session.game().rules().specials.is_empty(),
            "a run that has been given nothing should make nothing",
        );
        assert!(session.events().is_empty());
    }

    #[test]
    fn clearing_a_level_hands_over_what_it_is_holding_and_says_where_from() {
        // Which item that is belongs to the placement, not to this test: the
        // fill decides, and asking for a particular one here would only pin
        // the fill's current shape rather than the behavior.
        let mut session = Session::new(7);
        let held = session.holds(Location::LevelClear(0)).expect("the opener holds something");
        let seen = force_win(&mut session);
        assert!(
            seen.contains(&says(held, Some(Location::LevelClear(0)))),
            "clearing the opener did not hand over {} and say where from",
            item_name(held),
        );
        assert!(session.inventory().has(held));
    }

    #[test]
    fn a_cleared_level_pays_its_location_only_the_first_time() {
        // `update` sees a won board on every frame until something else
        // happens, so collecting has to survive being asked repeatedly.
        let mut session = Session::new(7);
        let held = session.holds(Location::LevelClear(0)).expect("the opener holds something");
        let first = force_win(&mut session);
        assert!(first.contains(&says(held, Some(Location::LevelClear(0)))));
        session.retry();
        let again = force_win(&mut session);
        // Other locations may well pay on the way (the end-of-level flourish
        // can chain, and chains are locations too). What must not happen is
        // this level's own clear paying a second time.
        let clear = location_index(Location::LevelClear(0), levels().len()).unwrap() as u16;
        assert!(
            !again.iter().any(|(_, from)| *from == clear),
            "clearing the same level paid its location twice",
        );
        assert!(session.inventory().has(held), "and it kept what it found");
    }

    #[test]
    fn lining_up_gems_checks_that_size_and_only_that_size() {
        // Each size is its own shape, so a five pays the five and leaves the
        // four for somebody who lines up a four.
        let mut session = Session::new(7);
        let matches = |session: &Session| -> Vec<u32> {
            session
                .checked()
                .iter()
                .filter_map(|id| match Location::from_id(*id) {
                    Some(Location::Match(gems)) => Some(gems),
                    _ => None,
                })
                .collect()
        };
        assert!(matches(&session).is_empty(), "a run that has swapped nothing has matched");

        // Laid on rather than played for, because which boards a seed deals
        // is its own business and this is about what a given match pays.
        let board = &mut session.game_mut().board;
        for c in 0..5 {
            board.set_gem(Pos::new(4, c), Some(Gem::plain(if c == 2 { 3 } else { 1 })));
        }
        board.set_gem(Pos::new(3, 2), Some(Gem::plain(1)));
        assert!(session.game_mut().try_swap(Pos::new(3, 2), Pos::new(4, 2)));
        for _ in 0..400 {
            session.update(16.0);
            if session.game().phase() == Phase::Idle {
                break;
            }
        }
        assert_eq!(
            session.game().swap_match(),
            5,
            "the board was laid out for a five and did not make one",
        );
        assert_eq!(matches(&session), [5], "a five paid the wrong sizes");
    }

    #[test]
    fn a_level_remembers_the_best_score_it_was_beaten_with() {
        let mut session = run_finding_no_unlock();
        assert_eq!(session.best_score(0), 0, "a run that has played nothing has a best score");

        // At least the pin rather than exactly it: the helper holds the score
        // there every frame while the flourish keeps adding to it, so the
        // best is taken a hair above what it was pinned at. Which is the
        // behavior wanted, since the score really does climb through the
        // flourish; the gaps below are wide enough that it cannot matter.
        force_win_at(&mut session, 9_000);
        let first = session.best_score(0);
        assert!(first >= 9_000, "a level beaten at 9,000 kept {first}");

        // A worse attempt does not take it away: the number belongs to the
        // level, not to the last go at it, which is the same rule the marks
        // follow.
        session.retry();
        force_win_at(&mut session, 4_000);
        assert_eq!(session.best_score(0), first, "a worse attempt lowered the best");

        session.retry();
        force_win_at(&mut session, 21_000);
        assert!(
            session.best_score(0) > first,
            "a better attempt did not raise it past {first}",
        );

        // Per level, and only where it was earned.
        assert_eq!(session.best_score(1), 0, "a level never played has a score");
        assert_eq!(session.best_score(999), 0, "a level that does not exist has a score");
    }

    #[test]
    fn a_lost_level_scores_nothing_it_can_keep() {
        // The best score is what a level was *beaten* with, which is the same
        // question the marks answer. An attempt that ran out of moves scored
        // points, and none of them are what any of this is about.
        let mut session = run_finding_no_unlock();
        session.game_mut().progress.score = 50_000;
        for _ in 0..4000 {
            if session.game().phase() == Phase::Finished {
                break;
            }
            if let Some((a, b)) = first_move(&mut session) {
                session.game_mut().try_swap(a, b);
            }
            session.update(16.0);
        }
        assert_eq!(session.game().status(), Status::Lost, "this run was supposed to lose");
        assert_eq!(session.best_score(0), 0, "a level that was never beaten kept a score");
    }

    #[test]
    fn a_restored_best_score_comes_back_and_cannot_be_talked_down() {
        let mut session = Session::new(7);
        session.restore_best_score(2, 31_000);
        assert_eq!(session.best_score(2), 31_000);

        // A save cannot take away what the run has already done, and reading
        // the same save twice cannot lower it.
        session.restore_best_score(2, 12_000);
        assert_eq!(session.best_score(2), 31_000, "a stale save lowered a best score");
        // Nor can it reach past the end of the ladder.
        session.restore_best_score(999, 5);
        assert_eq!(session.best_score(999), 0);
    }

    #[test]
    fn a_score_past_a_tier_checks_it_and_a_score_short_of_one_does_not() {
        let marks = |session: &Session| (session.level().silver, session.level().gold);

        // A run that finds no unlock by clearing, so the flourish has nothing
        // to mint and the pinned score is the score the marks are read off.
        // One that found an unlock would score on top of it and sail past the
        // mark this is checking it stays short of.
        let mut session = run_finding_no_unlock();
        let (silver, gold) = marks(&session);
        assert!(silver > 0 && gold > silver, "the opener has no tiers to test");
        force_win_at(&mut session, silver - 1);
        assert!(session.checked().contains(&Location::LevelClear(0).id()));
        assert!(
            !session.checked().contains(&Location::LevelSilver(0).id()),
            "a score short of silver checked it anyway",
        );

        // Past silver but short of gold.
        let mut session = run_finding_no_unlock();
        force_win_at(&mut session, gold - 1);
        assert!(session.checked().contains(&Location::LevelSilver(0).id()), "silver was missed");
        assert!(
            !session.checked().contains(&Location::LevelGold(0).id()),
            "a score short of gold checked it anyway",
        );

        // Past both. Exactly on the mark counts as reaching it.
        let mut session = run_finding_no_unlock();
        force_win_at(&mut session, gold);
        assert!(session.checked().contains(&Location::LevelSilver(0).id()));
        assert!(session.checked().contains(&Location::LevelGold(0).id()), "gold was missed");
    }

    #[test]
    fn a_mark_handed_back_on_its_own_says_only_itself() {
        // What a collected multiworld hands over. `!collect` checks the
        // locations holding that player's own items and leaves the rest, so a
        // level comes back with any mix of its three marks and no connection
        // between them: here the gold is taken on a level nobody has played.
        // A ladder that opens by clearing, so that restoring a location is
        // something that can open a level at all: under progressive unlocks
        // the ladder is what the run holds and none of this would move.
        let mut session =
            Session::set_up(7, Options { progressive_levels: 0, ..Options::default() });
        assert_eq!(session.marks_taken(3), 0, "a fresh run has taken no marks");

        session.restore(Location::LevelGold(3).id());
        assert_eq!(session.marks_taken(3), 0b100, "the gold said something about the others");
        // And the ladder has not moved, because nobody cleared anything. A
        // mark opens nothing; only a clear does.
        assert_eq!(session.unlocked(), 1, "a gold taken by collect opened the ladder");

        // The clear as well, which is the ordinary case and the one that must
        // keep reading as it always did.
        session.restore(Location::LevelClear(3).id());
        assert_eq!(session.marks_taken(3), 0b101, "the clear did not land beside the gold");
        assert_eq!(session.marks_taken(4), 0, "a neighboring level picked up a mark");
        // And the ladder is still shut, because this clear has three unplayed
        // levels under it: see `restored_clears_open_the_ladder_they_opened`.
        assert_eq!(session.unlocked(), 1, "a collected clear opened a ladder with a gap in it");
    }

    #[test]
    fn an_unlock_found_by_clearing_is_there_for_the_flourish_it_paid_for() {
        // The flourish turns leftover moves into specials, and which specials
        // it may mint is what the run holds. An unlock handed over for
        // clearing the level has to be in hand for the rest of that flourish,
        // or the one thing it could have changed has already happened by the
        // time it arrives.
        let (mut session, special) = run_finding_an_unlock();
        assert!(
            !has(session.game().rules().specials, special),
            "the run was already holding what it is meant to find",
        );

        let mut during_flourish = None;
        session.game_mut().progress.score = 1_000_000;
        while session.game().phase() != Phase::Finished {
            meet_everything_but_the_score(session.game_mut());
            if let Some((a, b)) = first_move(&mut session) {
                session.game_mut().try_swap(a, b);
            }
            session.update(16.0);
            if during_flourish.is_none()
                && matches!(session.game().phase(), Phase::CashingIn { .. })
            {
                during_flourish = Some(session.game().rules().specials);
            }
        }
        let during_flourish = during_flourish.expect("the level never cashed in its moves");
        assert!(
            has(during_flourish, special),
            "the board could not make a {special:?} until after the flourish that paid for it",
        );
    }

    /// Whether a set allows one particular special.
    fn has(set: SpecialSet, special: Special) -> bool {
        set.list().contains(&special)
    }

    #[test]
    fn a_mark_crossed_during_the_flourish_pays_while_it_is_still_running() {
        // Same reason, from the other end: the score climbs all the way
        // through the flourish, so a mark can be crossed in there, and what
        // crossing it pays is only worth anything while there is still
        // flourish left to spend it on. Waiting for the board to stop would
        // hand it over one moment too late.
        let (mut session, _) = run_finding_an_unlock();
        let silver = session.level().silver;
        assert!(silver > 0, "the opener has no silver mark to cross");

        let mut paid_while_playing = false;
        let mut at_clear = None;
        while session.game().phase() != Phase::Finished {
            // Held just under silver until the level clears, and let go the
            // moment it does. A board played out honestly can cross the mark
            // before it clears, and then there is nothing left for the
            // flourish to carry it over.
            if !session.game().cleared() {
                session.game_mut().progress.score = silver - 500;
                meet_everything_but_the_score(session.game_mut());
            }
            if let Some((a, b)) = first_move(&mut session) {
                session.game_mut().try_swap(a, b);
            }
            session.update(16.0);
            if at_clear.is_none() && session.game().cleared() {
                at_clear = Some(session.game().progress.score);
            }
            if session.game().status() == Status::Playing
                && session.checked().contains(&Location::LevelSilver(0).id())
            {
                paid_while_playing = true;
            }
        }

        assert!(
            at_clear.expect("the level never cleared") < silver,
            "it was already past silver when the level cleared, so this proves nothing",
        );
        assert!(
            session.checked().contains(&Location::LevelSilver(0).id()),
            "the flourish did not carry it over silver, so this proves nothing",
        );
        assert!(
            paid_while_playing,
            "silver waited for the board to stop before it paid",
        );
    }

    #[test]
    fn a_tier_is_judged_on_the_score_the_flourish_finished_on() {
        // The flourish keeps adding right up to the end, so a tier read
        // before it would be read off a smaller number than the player sees.
        // Run holding an unlock, because with none there is nothing to mint
        // and so nothing for the flourish to add.
        // A pinned seed, because what this needs is a board whose score at the
        // goal sits just under gold. Re-pin by sweeping seeds for one where
        // the goal is met below the mark and the flourish carries it over.
        let mut session = Session::new(1);
        session.receive(Item::Unlock(Special::LineH));
        let gold = session.level().gold;
        session.game_mut().progress.score = gold - 400;

        // Watched rather than inflated, and the score at the moment the goal
        // was met is what makes this mean anything: if it were already past
        // gold there, judging it early would look the same as judging it late.
        let mut at_goal = None;
        while session.game().phase() != Phase::Finished {
            if !session.game().cleared() {
                meet_everything_but_the_score(session.game_mut());
            }
            if let Some((a, b)) = first_move(&mut session) {
                session.game_mut().try_swap(a, b);
            }
            session.update(16.0);
            let said_cleared =
                session.game().events().iter().any(|e| e.kind == crate::game::EV_CLEARED);
            if at_goal.is_none() && said_cleared {
                at_goal = Some(session.game().progress.score);
            }
        }
        let at_goal = at_goal.expect("the level never said it was cleared");

        assert!(at_goal < gold, "it was already past gold at the goal, so this proves nothing");
        assert!(
            session.game().progress.score >= gold,
            "the flourish did not carry it over, so this proves nothing",
        );
        assert!(
            session.checked().contains(&Location::LevelGold(0).id()),
            "gold was judged at the goal rather than once the flourish had paid",
        );
    }

    /// Collects one Archipelago gem on the board in front of the session, by
    /// putting one where a match is about to happen.
    fn collect_one_gem(session: &mut Session) {
        let board = &mut session.game_mut().board;
        for c in 0..3 {
            board.set_gem(Pos::new(1, c), Some(Gem::plain(1)));
        }
        board.set_gem(Pos::new(1, 2), Some(Gem::plain(2)));
        board.set_gem(Pos::new(2, 2), Some(Gem::plain(1)));
        board.set_gem(Pos::new(0, 0), Some(Gem::archipelago()));
        let (a, b) = (Pos::new(1, 2), Pos::new(2, 2));
        assert!(session.game_mut().try_swap(a, b), "the setup swap was refused");
        for _ in 0..400 {
            session.update(16.0);
            if session.game().phase() == Phase::Idle {
                break;
            }
        }
    }

    #[test]
    fn collecting_a_gem_checks_the_next_in_the_levels_sequence() {
        // Which gem was cleared on the board says nothing about which check it
        // pays. They go in order, and the order belongs to the run: coming
        // back to a level and clearing one takes the next it has not had, not
        // the first.
        let mut session = Session::set_up(7, Options { ap_gems: 3, ..Options::default() });
        assert!(session.checked().is_empty());

        collect_one_gem(&mut session);
        // The gems it checked rather than everything it checked: the move
        // that clears a gem is a match and may set off a chain, and both of
        // those are locations too.
        let gems: Vec<u32> = session
            .checked()
            .iter()
            .copied()
            .filter(|id| matches!(Location::from_id(*id), Some(Location::ApGem { .. })))
            .collect();
        assert_eq!(
            gems,
            [Location::ApGem { level: 0, index: 0 }.id()],
            "the first gem collected did not check the first of the sequence",
        );

        // A fresh board on the same level, as a retry deals. The sequence
        // carries over rather than starting again.
        session.retry();
        collect_one_gem(&mut session);
        assert!(
            session.checked().contains(&Location::ApGem { level: 0, index: 1 }.id()),
            "a second playthrough checked the first gem again instead of the next",
        );
        // Counted rather than taking the length of everything checked, since
        // a match that clears a gem can set off a chain, and a chain is a
        // location too.
        let gems = session
            .checked()
            .iter()
            .filter(|id| matches!(Location::from_id(**id), Some(Location::ApGem { .. })))
            .count();
        assert_eq!(gems, 2, "two gems collected paid for {gems} checks");
    }

    #[test]
    fn a_level_stops_dealing_gems_once_its_checks_are_taken() {
        // The board is told how many are still worth spawning, so a level
        // whose run is exhausted deals none. Without it a player would keep
        // clearing gems that pay nothing.
        // The marks open, so the setting is the answer rather than a floor
        // under one: shutting them takes places away and asks for more gems to
        // make up the difference. See `ap_gems_per_level`.
        let mut session = Session::set_up(
            7,
            Options { ap_gems: 1, exclude_gold_and_silver: 0, ..Options::default() },
        );
        assert_eq!(session.game().ap_gems_wanted, 1, "the opening level should want its one");

        collect_one_gem(&mut session);
        assert!(session.checked().contains(&Location::ApGem { level: 0, index: 0 }.id()));

        session.retry();
        assert_eq!(
            session.game().ap_gems_wanted,
            0,
            "the level still wants gems after its only check was taken",
        );
    }

    #[test]
    fn a_level_drops_no_more_gems_than_it_has_checks_for() {
        // Not just no more at once: no more over the whole playthrough. A gem
        // that falls after the level's last check is taken is one the player
        // clears for nothing, which reads as the check being broken.
        // At odds the yaml does not offer, so this cannot pass by a second gem
        // simply not happening to fall: one refilled gem in two is one of
        // these, and a level refills hundreds.
        // The marks open, for the same reason as the test above: one check on
        // this level is what is being played out, and shutting them would ask
        // for a second.
        let mut session = Session::set_up(
            7,
            Options {
                ap_gems: 1,
                ap_gem_odds: 2,
                exclude_gold_and_silver: 0,
                ..Options::default()
            },
        );
        collect_one_gem(&mut session);
        assert!(session.checked().contains(&Location::ApGem { level: 0, index: 0 }.id()));

        // Play the rest of the level out. The one check is gone, so nothing
        // more should ever fall here.
        for _ in 0..4000 {
            if session.game().status() != Status::Playing {
                break;
            }
            if session.game().accepts_input() {
                match first_move(&mut session) {
                    Some((a, b)) => {
                        session.game_mut().try_swap(a, b);
                    }
                    None => break,
                }
            }
            session.update(16.0);
            assert!(
                session.game().board.ap_gems().is_empty(),
                "a gem fell after the level's only check had been taken",
            );
        }
    }

    #[test]
    fn a_run_asking_for_no_gems_is_dealt_none() {
        // None is a thing a run can actually ask for only while the marks are
        // open. With them shut the pool has nowhere else to go and the floor
        // overrides the ask, which is what the setting being a floor means.
        let mut session = Session::set_up(
            7,
            Options { ap_gems: 0, exclude_gold_and_silver: 0, ..Options::default() },
        );
        assert_eq!(session.game().ap_gems_wanted, 0);
        for _ in 0..600 {
            session.update(16.0);
            if let Some((a, b)) = first_move(&mut session) {
                session.game_mut().try_swap(a, b);
            }
            assert!(
                session.game().board.ap_gems().is_empty(),
                "a run that asked for no gems was dealt one",
            );
        }
    }

    #[test]
    fn a_chain_checks_its_location_and_pays_once() {
        // Two deep turns up by itself soon enough: a clear that drops gems
        // into another match. Pinned, because "soon enough" is only true of
        // most boards and this one has three moves to do it in.
        let mut session = Session::new(0);
        let chain = Location::Chain(SHORTEST_CHAIN).id();
        for _ in 0..4000 {
            if session.checked().contains(&chain) {
                break;
            }
            if session.game().phase() == Phase::Idle && session.game().status() == Status::Playing {
                if let Some((a, b)) = first_move(&mut session) {
                    session.game_mut().try_swap(a, b);
                }
            }
            session.update(16.0);
        }
        assert!(session.checked().contains(&chain), "no chain was ever registered");
        if let Some(held) = session.holds(Location::Chain(SHORTEST_CHAIN)) {
            assert!(session.inventory().has(held), "the chain did not pay what it holds");
        }

        // And it is spent. Playing on, chains of two keep happening, and none
        // of them is worth anything a second time. Counted as visits to the
        // location rather than as items, because other locations on this same
        // level hand over moves for it too.
        for _ in 0..2000 {
            if session.game().phase() == Phase::Idle && session.game().status() == Status::Playing {
                if let Some((a, b)) = first_move(&mut session) {
                    session.game_mut().try_swap(a, b);
                }
            }
            session.update(16.0);
        }
        let visits = session.checked().iter().filter(|id| **id == chain).count();
        assert_eq!(visits, 1, "the location was checked {visits} times");
    }

    #[test]
    fn a_run_finds_bonus_items_and_they_turn_up_in_what_it_is_carrying() {
        // The loop the player sees: the pool holds some, the fill puts them
        // somewhere, and checking that somewhere leaves the bar along the
        // bottom with something in it. Every link of that is tested on its
        // own; this is the one that says they are joined up.
        let mut session = Session::new(7);
        assert!(
            CONSUMABLES.iter().all(|kind| session.consumables(*kind) == 0),
            "a run opened already carrying something to spend",
        );

        let holding: Vec<(Location, Consumable)> = locations(session.level_count())
            .into_iter()
            .filter_map(|at| match session.holds(at) {
                Some(Item::Consumable(kind)) => Some((at, kind)),
                _ => None,
            })
            .collect();
        assert!(
            !holding.is_empty(),
            "a run set up the usual way hid no bonus items anywhere in the world",
        );

        let mut owed = [0u32; CONSUMABLES.len()];
        for (at, kind) in &holding {
            owed[kind.code() as usize] += 1;
            session.restore(at.id());
        }
        for kind in CONSUMABLES {
            assert_eq!(
                session.consumables(kind),
                owed[kind.code() as usize],
                "the run found {} of {kind:?} and is carrying {}",
                owed[kind.code() as usize],
                session.consumables(kind),
            );
        }
    }

    #[test]
    fn a_restored_location_rebuilds_what_it_gave_without_announcing_it() {
        // Coming back to a run has to leave it holding what it held. Replaying
        // the finds through the feed would be a wall of news about nothing.
        // Two locations that hold something, whatever the fill put there.
        let mut session = Session::new(7);
        let found: Vec<(Location, Item)> = locations(session.level_count())
            .into_iter()
            .filter_map(|at| session.holds(at).map(|item| (at, item)))
            .take(2)
            .collect();
        assert_eq!(found.len(), 2, "the placement is too empty to test with");

        for (at, _) in &found {
            session.restore(at.id());
        }
        for (at, item) in &found {
            assert!(
                session.inventory().has(*item),
                "{} did not give back {}",
                location_name(*at),
                item_name(*item),
            );
        }
        assert!(session.events().is_empty(), "restoring announced itself");

        // And the board in play is what the restored run may do.
        let mut expected = session.level().clone();
        session.inventory().apply(session.index(), &mut expected);
        assert_eq!(session.game().rules().specials, expected.rules.specials);
    }

    #[test]
    fn a_restored_location_cannot_be_found_again() {
        let mut session = Session::new(7);
        let at = locations(session.level_count())
            .into_iter()
            .find(|at| matches!(session.holds(*at), Some(Item::Moves { .. })))
            .expect("something in the placement stacks");
        let Some(Item::Moves { level }) = session.holds(at) else { unreachable!() };

        session.restore(at.id());
        session.restore(at.id());
        assert_eq!(session.inventory().moves_found(level), 1, "restoring twice paid twice");
        assert_eq!(session.checked(), [at.id()], "and it was written down twice");
    }

    // ---- under a multiworld ----

    #[test]
    fn a_multiworld_run_records_its_checks_and_pays_itself_nothing() {
        // The one thing that changes under Archipelago. A location still
        // counts as checked, because that is what the client sends on and what
        // the level picker reads, and what was in it is the server's to hand
        // over rather than ours to find.
        let mut session = climbing(7);
        // What the solo fill put there, so this can say that item did not
        // arrive rather than only that nothing did.
        let held = session.holds(Location::LevelClear(0)).expect("the opener holds something");
        session.set_remote(true);
        assert_eq!(session.holds(Location::LevelClear(0)), None, "the placement is still being read");

        let seen = force_win(&mut session);
        assert!(
            session.checked().contains(&Location::LevelClear(0).id()),
            "the clear went unrecorded, so a client would have nothing to send",
        );
        assert!(seen.is_empty(), "a multiworld run paid itself: {seen:?}");
        assert!(!session.inventory().has(held), "and it is holding what nobody sent it");
    }

    #[test]
    fn a_setting_changed_under_a_multiworld_leaves_the_multiworld_in_charge() {
        // A client applies the settings the server sent it after connecting,
        // and changing one deals the whole run again. Everything else about
        // the session is meant to go; this must not, or the run quietly starts
        // finding its own items in a seed it does not own.
        let mut session = climbing(7);
        session.set_remote(true);
        let at = setting_index(PROGRESSIVE_LEVELS).expect("the ladder setting is in the table");
        assert!(session.set_option(at, 1), "the setting would not take");
        assert!(session.remote(), "the re-deal forgot the multiworld");
        assert_eq!(
            session.holds(Location::LevelClear(0)),
            None,
            "and started reading the placement again",
        );
    }

    #[test]
    fn an_item_from_the_multiworld_arrives_by_its_number_and_says_it_came_from_nowhere() {
        let mut session = climbing(7);
        session.set_remote(true);
        let item = Item::Unlock(Special::Rainbow);

        assert!(session.receive_id(item.id()), "the rainbow was refused");
        assert!(session.inventory().has(item));
        // No location of ours, which is what tells the feed to say "received"
        // rather than naming a place on our own board.
        assert_eq!(announced(session.events()), [says(item, None)]);
        // And the board in front of the player may now make one, without
        // waiting for the next level to be dealt.
        assert!(has(session.game().rules().specials, Special::Rainbow));
    }

    #[test]
    fn a_number_the_game_has_no_item_for_is_refused_quietly() {
        let mut session = climbing(7);
        session.set_remote(true);
        // Three ways a number can fail to name an item here: nothing in the
        // gaps between the blocks, nothing for a special nobody can hold, and
        // nothing for a level past the end of this ladder. The last is the one
        // a real multiworld could produce, off a longer ladder than ours.
        let past_the_ladder = Item::Moves { level: session.level_count() }.id();
        let past_the_noises = Item::Filler(*NOISES.last().expect("there are noises")).id() + 1;
        for id in [past_the_noises, Special::Archipelago.code() as u32, past_the_ladder] {
            assert!(!session.receive_id(id), "{id} was taken for an item");
            assert!(session.events().is_empty(), "{id} announced something");
        }
        assert_eq!(session.inventory(), &Inventory::empty(), "something got in");
    }

    #[test]
    fn a_resent_unlock_changes_nothing_and_says_nothing() {
        // A server resends the whole list on a reconnect, so this is the
        // ordinary path rather than a corner of one.
        let mut session = climbing(7);
        session.set_remote(true);
        let item = Item::Unlock(Special::Rocket);
        assert!(session.receive_id(item.id()));
        assert!(!session.receive_id(item.id()), "the second copy was treated as news");
        assert!(session.events().is_empty(), "and it was announced twice");
    }

    #[test]
    fn each_received_item_is_announced_once_however_many_arrive() {
        // A whole list arrives as a run of these calls, and each has to report
        // what it alone was worth. Holding on to the last call's events would
        // hand the page the first item again with the second, and so on: fifty
        // items would announce more than a thousand.
        let mut session = climbing(7);
        session.set_remote(true);
        let mut seen = Vec::new();
        let sent = [
            Item::Unlock(Special::Cross),
            Item::Consumable(Consumable::Rocket),
            Item::Moves { level: 0 },
            Item::Filler(Noise::SadTrombone),
        ];
        for item in sent {
            assert!(session.receive_id(item.id()), "{} was refused", item_name(item));
            assert_eq!(session.events().len(), 1, "{} did not arrive alone", item_name(item));
            seen.extend(announced(session.events()));
        }
        assert_eq!(seen, sent.iter().map(|item| says(*item, None)).collect::<Vec<_>>());
    }

    #[test]
    fn the_ladder_opens_by_received_unlock_under_a_multiworld() {
        // Nothing here opens a level any more, so this is the whole of how a
        // multiworld run climbs.
        let mut session = Session::set_up(7, Options::default());
        session.set_remote(true);
        assert_eq!(session.unlocked(), 1, "a run that has been sent nothing is at the bottom");
        assert!(session.receive_id(Item::LevelUnlock.id()));
        assert_eq!(session.unlocked(), 2);
        assert!(session.receive_id(Item::LevelUnlock.id()));
        assert_eq!(session.unlocked(), 3);
    }

    #[test]
    fn forgetting_the_items_and_being_resent_them_lands_where_it_started() {
        // What a reconnect is: the server sends the whole list again from the
        // beginning, and the run has to come out holding exactly what it held.
        // Everything but the unlocks stacks, so without the forgetting this
        // doubles.
        let mut session = climbing(7);
        session.set_remote(true);
        let sent = [
            Item::Unlock(Special::Rainbow),
            Item::Moves { level: 0 },
            Item::Moves { level: 0 },
            Item::Consumable(Consumable::Rocket),
            Item::LevelUnlock,
            Item::Filler(Noise::DoorKnock),
            Item::Filler(Noise::DoorKnock),
        ];
        for item in sent {
            session.receive_id(item.id());
        }
        let held = session.inventory().clone();
        let checked = session.checked().to_vec();

        session.forget_items();
        assert_eq!(session.inventory(), &Inventory::empty(), "something survived the forgetting");
        for item in sent {
            session.receive_id(item.id());
        }
        assert_eq!(session.inventory(), &held, "a reconnect did not land where it started");
        assert_eq!(session.checked(), &checked[..], "and it lost track of what it had checked");
    }

    #[test]
    fn forgetting_the_items_shuts_the_ladder_and_the_specials_again() {
        // The two things read off the inventory rather than kept beside it. A
        // forgetting that left either standing would let a run play a level
        // the server has not opened for it.
        let mut session = Session::set_up(7, Options::default());
        session.set_remote(true);
        session.receive_id(Item::LevelUnlock.id());
        session.receive_id(Item::Unlock(Special::Cross).id());
        assert_eq!(session.unlocked(), 2);
        assert!(has(session.game().rules().specials, Special::Cross));

        session.forget_items();
        assert_eq!(session.unlocked(), 1, "the ladder stayed open");
        assert!(!has(session.game().rules().specials, Special::Cross), "the cross stayed minted");
    }

    #[test]
    fn a_run_knows_when_it_has_finished_the_game() {
        // What a client tells the server, and the same rule the apworld gates
        // its own completion on. Under a multiworld a restored location only
        // records the check, which is exactly what a goal is read from when
        // every check counts.
        let last = levels().len() - 1;
        let mut session = Session::set_up(
            7,
            Options { goal: Goal::ClearLastLevel, earned_progress_only: 0, ..Options::default() },
        );
        session.set_remote(true);
        assert!(!session.goal_met(), "a run that has cleared nothing has finished");
        // Clearing a level short of the last one is not the goal this run took.
        session.restore(Location::LevelClear(last - 1).id());
        assert!(!session.goal_met(), "the wrong level counted");
        session.restore(Location::LevelClear(last).id());
        assert!(session.goal_met(), "the last level was cleared and the run is not over");
    }

    #[test]
    fn what_finishing_means_is_the_setting_the_run_chose() {
        // The goal setting is the only difference between these two runs, and
        // one of them is finished.
        let last = levels().len() - 1;
        let counting = |goal| Options { goal, earned_progress_only: 0, ..Options::default() };
        let done_at_the_top = Session::set_up(7, counting(Goal::ClearLastLevel));
        let done_everywhere = Session::set_up(7, counting(Goal::ClearEveryLevel));
        for mut session in [done_at_the_top, done_everywhere] {
            let wanted = session.options().goal;
            session.set_remote(true);
            session.restore(Location::LevelClear(last).id());
            assert_eq!(
                session.goal_met(),
                wanted == Goal::ClearLastLevel,
                "clearing only the last level finished a {wanted:?} run or failed to",
            );
        }
    }

    /// What the level select's two status marks are read from.
    #[test]
    fn a_level_says_how_many_of_its_gems_have_been_taken() {
        let mut session = Session::new(7);
        let wanted = session.gems_per_level();
        assert!(wanted > 0, "a run with no gems in it proves nothing here");
        assert_eq!(session.gems_found(2), 0, "a fresh run has taken one");

        session.restore(Location::ApGem { level: 2, index: 0 }.id());
        assert_eq!(session.gems_found(2), 1);
        assert_eq!(session.gems_found(3), 0, "a gem was counted against the wrong level");

        for index in 0..wanted {
            session.restore(Location::ApGem { level: 2, index }.id());
        }
        assert_eq!(session.gems_found(2), wanted, "the level never reads as finished");
    }

    #[test]
    fn a_level_says_whether_its_moves_upgrade_has_turned_up() {
        let mut session = Session::new(7);
        // One per level today, which is why the mark is found or not found
        // rather than a fraction. It fills by thirds the day the pool carries
        // three of them, which is what reading the total out of the pool is
        // for.
        assert_eq!(session.moves_total(3), 1, "a level carries some other number of upgrades now");
        assert_eq!(session.moves_found(3), 0);

        assert!(session.receive(Item::Moves { level: 3 }));
        assert_eq!(session.moves_found(3), 1, "the upgrade did not read as found");
        assert_eq!(session.moves_found(4), 0, "it was counted against the wrong level");
    }

    #[test]
    fn a_save_from_somewhere_else_is_ignored_rather_than_believed() {
        let mut session = Session::new(7);
        session.restore(9_999);
        session.restore(Location::LevelClear(session.level_count() + 5).id());
        assert!(session.checked().is_empty(), "an id from nowhere was taken as a location");
        assert!(session.inventory().specials().is_empty());
    }

    #[test]
    fn moves_arriving_during_a_level_go_on_the_counter_in_front_of_the_player() {
        // What a multiworld delivering mid level looks like. Waiting until the
        // next deal would mean an item that does nothing for the level it was
        // sent to.
        let mut session = Session::new(7);
        let before = session.game().moves_left;
        let budget = session.game().spec.moves;

        let upgrade = session.game().spec.moves_upgrade;
        assert!(upgrade > 0, "the opening level grants nothing, so this proves nothing");
        assert!(session.receive(Item::Moves { level: 0 }));
        assert_eq!(session.game().moves_left, before + upgrade);
        assert_eq!(session.game().spec.moves, budget + upgrade, "and the budget grew with it");
    }

    #[test]
    fn an_item_from_outside_the_ladder_reaches_the_board_in_play() {
        // How the multiworld delivers. An unlock arriving during a level has
        // to open up that level, not the one after it.
        let mut session = Session::new(7);
        assert!(session.game().rules().specials.is_empty());

        assert!(session.receive(Item::Unlock(Special::Rocket)));
        assert_eq!(
            session.game().rules().specials,
            SpecialSet { rocket: true, ..SpecialSet::NONE },
            "the board in front of the player did not open up",
        );
        assert!(!session.receive(Item::Unlock(Special::Rocket)), "the second is not news");
    }

    #[test]
    fn a_new_session_starts_on_the_first_level_only() {
        let session = Session::new(7);
        assert_eq!(session.index(), 0);
        assert_eq!(session.unlocked(), 1);
        assert_eq!(session.level_name(), b"First Light");
    }

    #[test]
    fn the_whole_ladder_is_readable_for_a_level_picker() {
        let session = Session::new(7);
        let blob = String::from_utf8(session.level_names().to_vec()).unwrap();
        let names: Vec<&str> = blob.split('\n').collect();
        assert_eq!(names.len(), session.level_count());
        assert_eq!(names[0], "First Light");
        assert!(names.iter().all(|name| !name.is_empty()));
    }

    #[test]
    fn locked_levels_refuse_to_load() {
        let mut session = Session::new(7);
        assert!(!session.load(3), "level 4 has not been earned");
        assert!(!session.load(999));
        assert_eq!(session.index(), 0);
        assert!(session.load(0), "the current level can always be reloaded");
    }

    #[test]
    fn winning_unlocks_the_next_level() {
        let mut session = climbing(7);
        force_win(&mut session);
        assert_eq!(session.unlocked(), 2);
        assert!(session.next_level());
        assert_eq!(session.index(), 1);
        // Read off the ladder rather than written down here. What this is
        // about is that moving on lands on the next level, not what that level
        // happens to be called this month.
        assert_eq!(session.level_name(), levels()[1].name.as_bytes());
    }

    #[test]
    fn the_ladder_ends_cleanly() {
        let mut session = climbing(7);
        let last = session.level_count() - 1;
        session.unlocked = session.level_count();
        assert!(session.load(last));
        assert!(!session.next_level(), "there is nothing after the last level");
        assert_eq!(session.index(), last);
    }

    /// The whole of what the setting changes, from the player's side.
    #[test]
    fn a_ladder_that_opens_by_item_does_not_open_by_clearing() {
        let mut options = Options::default();
        options.progressive_levels = 1;
        let mut session = Session::set_up(7, options);
        assert_eq!(session.unlocked(), 1, "a fresh run opened more than the first level");

        // Clearing the level it is on opens nothing, which is the difference.
        // Said to the session the way winning says it, since what is being
        // checked is that the count does not follow the win.
        session.unlocked = 9;
        assert_eq!(session.unlocked(), 1, "a clear opened a level the run was not handed");
        assert!(!session.load(1), "a level nobody has been handed can be played");

        // The item is what opens them, one each, in order.
        assert!(session.receive(Item::LevelUnlock));
        assert_eq!(session.unlocked(), 2);
        assert!(session.load(1), "the level the unlock opened cannot be played");
        assert!(!session.load(2), "one unlock opened two levels");

        assert!(session.receive(Item::LevelUnlock));
        assert_eq!(session.unlocked(), 3);

        // And the spares stop at the top of the ladder rather than counting
        // past it.
        for _ in 0..session.level_count() + 5 {
            session.receive(Item::LevelUnlock);
        }
        assert_eq!(session.unlocked(), session.level_count());
    }

    #[test]
    fn a_ladder_that_opens_by_clearing_ignores_the_item() {
        // The other way round: the count a clear keeps is the answer, and an
        // unlock arriving from somewhere changes nothing. It cannot arrive in
        // a solo run set up this way, because none are in the pool, but a
        // multiworld can send anything.
        let mut session = climbing(7);
        assert_eq!(session.unlocked(), 1);
        session.receive(Item::LevelUnlock);
        assert_eq!(session.unlocked(), 1, "an unlock opened a level in a run not using them");
        session.unlocked = 3;
        assert_eq!(session.unlocked(), 3);
    }

    #[test]
    fn levels_are_reproducible_but_not_identical() {
        let a = climbing(99);
        let b = climbing(99);
        assert!(a
            .game()
            .board
            .positions()
            .all(|p| a.game().board.gem(p) == b.game().board.gem(p)));

        let mut c = climbing(99);
        c.unlocked = c.level_count();
        c.load(1);
        let differs = c
            .game()
            .board
            .positions()
            .any(|p| c.game().board.gem(p) != a.game().board.gem(p));
        assert!(differs, "each level should deal its own board");
    }

    #[test]
    fn restoring_progress_is_clamped_to_the_ladder() {
        // A run whose ladder opens by clearing, because this is about the
        // count a save hands back, and a run opening it by item has no such
        // count: what it holds is the answer. That is
        // `a_ladder_that_opens_by_item_does_not_open_by_clearing`.
        let mut session = climbing(7);
        session.set_unlocked(4);
        assert_eq!(session.unlocked(), 4);
        assert!(session.load(3));
        session.set_unlocked(0);
        assert_eq!(session.unlocked(), 4, "restoring never takes a level away");
        session.set_unlocked(9_999);
        assert_eq!(session.unlocked(), session.level_count());
    }

    /// Every gem on the board, for comparing one deal against another.
    fn deal_of(session: &Session) -> Vec<Option<crate::board::Gem>> {
        let board = &session.game().board;
        board.positions().map(|p| board.gem(p)).collect()
    }

    #[test]
    fn another_go_at_a_level_deals_a_different_board() {
        // A level that laid out badly should be one restart away from a better
        // board rather than something to grind against.
        let mut session = Session::new(7);
        let before = deal_of(&session);
        session.retry();
        assert_ne!(before, deal_of(&session), "retrying replayed the same deal");
    }

    #[test]
    fn a_run_walked_the_same_way_deals_the_same_boards() {
        // Rerolling is per level start, not per call: a whole run still
        // follows from its seed, which is what the screenshot tooling and the
        // difficulty bots rely on.
        let walk = |seed| {
            let mut session = climbing(seed);
            session.retry();
            session.set_unlocked(3);
            assert!(session.load(2));
            deal_of(&session)
        };
        assert_eq!(walk(42), walk(42), "the same run dealt two different sets of boards");
        assert_ne!(walk(42), walk(43), "two runs dealt the same boards");
    }

    #[test]
    fn retry_restores_the_level_without_unlocking_anything() {
        let mut session = climbing(7);
        let (a, b) = first_move(&mut session).unwrap();
        session.game_mut().try_swap(a, b);
        for _ in 0..200 {
            session.update(16.0);
        }
        session.retry();
        assert_eq!(session.game().progress.score, 0);
        assert_eq!(session.unlocked(), 1);
    }
}
