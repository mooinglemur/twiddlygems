"""What the rules promise, asked of Archipelago's own state machine."""

from BaseClasses import CollectionState, ItemClassification, LocationProgressType, PlandoOptions
from Options import ExcludeLocations

from . import TwiddlyGemsTestBase
from .. import GAME_DATA, ITEMS_BY_NAME, LOCATION_GROUPS, LOCATIONS, SETTINGS


LEVELS = GAME_DATA["levels"]

#: The items with no count of their own, which split a total between them. How
#: many of one of these a world holds is a roll rather than a number, so they
#: are the exception to every check below that counts copies.
SHARED = [
    item["name"]
    for item in ITEMS_BY_NAME.values()
    if isinstance(item["count"], dict) and "share_of" in item["count"]
]

#: The ladder's own item, which the pool holds many of on purpose.
LADDER = "Progressive Level Unlock"

#: The items the pool may hold any number of, because they are what the
#: leftover locations are topped up with. The named filler: each one does
#: nothing but make its own sound. Read from the engine, which is the side that
#: decides, rather than listed here where the list would go stale.
TOP_UP = {item["name"] for item in ITEMS_BY_NAME.values() if item["top_up"]}

#: The traps, which take a share of that top-up instead of a count of their
#: own. Read off the classification the engine writes.
TRAPS = {
    item["name"] for item in ITEMS_BY_NAME.values() if item["classification"] == "trap"
}

#: How many levels from the bottom go down bare-handed. Read from the engine
#: rather than written here, because it is the engine's decision and a second
#: copy would be one to keep in step.
FIRST_GATED_LEVEL = GAME_DATA["first_gated_level"]

#: The special each level asks for by name, parallel to ``LEVELS`` and empty
#: where the level asks for nothing in particular.
#:
#: A level with an entry here is outside the band's any-one-of-five rule: it is
#: not in logic until that one special is found. Read from the engine for the
#: same reason ``FIRST_GATED_LEVEL`` is, and it is why the band checks below
#: skip the levels that have one rather than pretending the rule is uniform.
LEVEL_NEEDS = GAME_DATA["level_needs"]

UNLOCKS = [
    "Horizontal Line Clear",
    "Vertical Line Clear",
    "Cross Clear",
    "Rainbow",
    "Rocket",
]


class TestDefault(TwiddlyGemsTestBase):
    """The default yaml, which is the only yaml there is so far."""

    options: dict = {}

    def test_a_yaml_that_says_nothing_has_its_marks_shut(self) -> None:
        # The default since 2026-10-17. Both marks ask for all five specials
        # and that level's upgrade, so a run which never mentioned them should
        # not be made to chase scores to find its progression. The value
        # arrives here through the generated options table, so this is also
        # what catches the engine's default and the world's disagreeing.
        for location in self.multiworld.get_locations(self.player):
            if not location.name.endswith(("Silver", "Gold")):
                continue
            self.assertEqual(
                location.progress_type,
                LocationProgressType.EXCLUDED,
                f"{location.name} may hold progression in a run that asked for nothing",
            )

    def test_the_opening_level_needs_nothing(self) -> None:
        # Sphere one. Until this goes down there is not a location in the game
        # a player can check, so a seed where it asks for anything is a seed
        # nobody can start.
        self.assertTrue(self.can_reach_location("Level 1 Clear"))

    def test_the_ladder_is_shut_past_the_level_a_run_has_reached(self) -> None:
        # The default opens the ladder by item, so the clears are a real chain
        # of spheres rather than all sitting in the first one.
        self.assertTrue(self.can_reach_location("Level 1 Clear"))
        for index in range(2, len(LEVELS) + 1):
            self.assertFalse(
                self.can_reach_location(f"Level {index} Clear"),
                f"level {index} is open to a run that has found nothing",
            )

        # The whole ladder in hand opens the teaching half and no further: from
        # the sixth level on, a clear wants something to make as well as
        # somewhere to make it.
        self.collect_by_name(LADDER)
        for index in range(1, FIRST_GATED_LEVEL + 1):
            self.assertTrue(
                self.can_reach_location(f"Level {index} Clear"),
                f"level {index} asks for more than its place in the ladder",
            )
        for index in range(FIRST_GATED_LEVEL + 1, len(LEVELS) + 1):
            self.assertFalse(
                self.can_reach_location(f"Level {index} Clear"),
                f"level {index} goes down bare-handed, past where a tool is asked for",
            )

        # Any one of them is enough for the middle of the ladder, except where
        # a level names the special it wants: those are not in the band's rule
        # at all and are checked on their own, below. The top is not in it
        # either, for its own reason.
        self.collect_by_name(UNLOCKS[0])
        for index in range(FIRST_GATED_LEVEL + 1, len(LEVELS)):
            if LEVEL_NEEDS[index - 1]:
                continue
            self.assertTrue(
                self.can_reach_location(f"Level {index} Clear"),
                f"level {index} wants more than one special, where the rule says any",
            )
        self.assertFalse(
            self.can_reach_location(f"Level {len(LEVELS)} Clear"),
            "the top of the ladder went down one special short of the set",
        )
        self.collect_by_name(UNLOCKS[1:])
        self.assertTrue(
            self.can_reach_location(f"Level {len(LEVELS)} Clear"),
            "the top of the ladder will not go down holding every special",
        )

    def test_each_special_on_its_own_opens_the_middle_of_the_ladder(self) -> None:
        # The rule says *any* of the five, so it has to hold for each of them
        # one at a time. A rule that were true of only some would be true on
        # some seeds and false on others, which is the shape of thing that
        # strands a player halfway up with no way to say why.
        #
        # Levels that name the special they want are not making that promise
        # and are checked below instead.
        for special in UNLOCKS:
            state = self.multiworld.get_all_state(False)
            for _ in range(len(LEVELS)):
                state.collect(self.world.create_item(LADDER), prevent_sweep=True)
            state.collect(self.world.create_item(special), prevent_sweep=True)
            for index in range(FIRST_GATED_LEVEL + 1, len(LEVELS)):
                if LEVEL_NEEDS[index - 1]:
                    continue
                self.assertTrue(
                    self.multiworld.get_location(f"Level {index} Clear", self.player)
                    .can_reach(state),
                    f"level {index} will not go down holding only {special}",
                )

    def test_a_level_that_names_a_special_wants_that_one_and_no_other(self) -> None:
        # The other side of the exception above. A tall board of jelly is bad
        # for a line clear and fine for a rocket, so the level says so, and the
        # logic must hold it shut against the other four rather than merely
        # open it for the one.
        wanted = [
            (index + 1, needs) for index, needs in enumerate(LEVEL_NEEDS) if needs
        ]
        if not wanted:
            self.skipTest("no level names a special, so there is nothing to check")
        for number, needs in wanted:
            for special in UNLOCKS:
                # Built from nothing rather than from `get_all_state`, which
                # hands back a state holding every item in the world: against
                # that, "can this be reached" is always yes and a check that
                # something is *shut* proves nothing at all.
                state = CollectionState(self.multiworld)
                for _ in range(len(LEVELS)):
                    state.collect(self.world.create_item(LADDER), prevent_sweep=True)
                state.collect(self.world.create_item(special), prevent_sweep=True)
                reached = (
                    self.multiworld.get_location(f"Level {number} Clear", self.player)
                    .can_reach(state)
                )
                if special == needs:
                    self.assertTrue(
                        reached,
                        f"level {number} asks for {needs} and will not go down holding it",
                    )
                else:
                    self.assertFalse(
                        reached,
                        f"level {number} asks for {needs} but went down holding {special}",
                    )

    def test_a_score_mark_wants_the_specials(self) -> None:
        # Nearly all of a good score comes from the flourish at the end of a
        # level, and the flourish has nothing to mint without the unlocks. A
        # run holding none of them is at best flipping a coin for a mark, and
        # logic should not depend on a coin landing.
        self.assertFalse(self.can_reach_location("Level 1 Silver"))
        for unlock in UNLOCKS[:-1]:
            self.collect_by_name(unlock)
            self.assertFalse(
                self.can_reach_location("Level 1 Silver"),
                f"silver was reachable while {UNLOCKS[-1]} was still missing",
            )
        self.collect_by_name(UNLOCKS[-1])
        self.assertTrue(self.can_reach_location("Level 1 Silver"))

    def test_a_gold_wants_that_levels_own_moves(self) -> None:
        # Gold means beating a level as well as it can be beaten, so
        # everything that level has to offer should be in hand first. The
        # upgrade for it may be found anywhere at all, including on a later
        # level, which is exactly why it cannot be kept on this one.
        # Level two first, since the ladder opens by item: a mark on a level
        # nobody can play is a mark nobody can reach.
        self.collect_by_name("Progressive Level Unlock")
        self.collect_by_name(UNLOCKS)
        self.assertTrue(self.can_reach_location("Level 2 Silver"))
        self.assertFalse(self.can_reach_location("Level 2 Gold"))

        # One item, holding the whole of what that level grants. The pool may
        # hold more than one of it, because leftover locations are topped up
        # with upgrades, so this takes a single copy rather than all of them.
        upgrades = self.get_items_by_name("Level 2 Moves Upgrade")
        self.assertGreaterEqual(len(upgrades), 1, "that level's upgrade is not in the pool")
        self.collect(upgrades[0])
        self.assertTrue(self.can_reach_location("Level 2 Gold"))

    def test_only_the_gems_this_run_asked_for_are_in_its_world(self) -> None:
        # Every level's ten gems are in the table, because the table is a
        # datapackage and the same for everybody. A run plays over as many of
        # them as it needs, and no more: nothing spawns for the rest, so an
        # item left in one could never be found.
        #
        # Two a level by default, although the setting asks for one: the marks
        # are shut by default now, which takes two locations a level away from
        # the items that most need one, and the gem floor rises to cover it.
        levels = len(LEVELS)
        per_level = self.world._ap_gems_per_level()
        self.assertEqual(per_level, 2, "a default run should have the floor raised to two")

        named = [at for at in LOCATIONS if "gem_index" in at]
        self.assertEqual(
            len(named),
            levels * GAME_DATA["ap_gems_per_level"],
            "the table should hold every level's ten however few are played",
        )
        in_play = [at for at in self.world._locations_in_play() if "gem_index" in at]
        self.assertEqual(len(in_play), levels * per_level, "the world is not playing that many")
        self.assertTrue(
            all(at["gem_index"] < per_level for at in in_play),
            "the gems in play should be the start of each level's sequence",
        )

        # And the world built only those: asking for a location it did not
        # create raises.
        self.world.get_location(f"Level 1 AP Gem {per_level}")
        with self.assertRaises(KeyError):
            self.world.get_location(f"Level 1 AP Gem {per_level + 1}")

    def test_the_leftover_locations_hold_filler_and_nothing_borrowed(self) -> None:
        # There are more places to look than things to find, so the rest are
        # topped up. What with matters: a spare unlock would be a second
        # answer to a question the rules have settled, and a spare moves
        # upgrade is worth nothing at all, because a level's upgrade lands
        # whole and once. Either would tell the player they had found
        # something when they had not. What is left is the named filler, every
        # one of which does nothing but make its own sound.
        #
        # Drawn rather than taken in turn, so this asks for a handful and
        # checks both halves of that: every answer is one the engine offered,
        # and they are not all the same answer. Thirty identical names in one
        # player's feed would read as a bug in the fill.
        drawn = {self.world.get_filler_item_name() for _ in range(60)}
        self.assertTrue(
            drawn <= TOP_UP,
            f"the filler drew {drawn - TOP_UP}, which the engine did not offer for topping up",
        )
        self.assertGreater(len(drawn), 1, "sixty draws came back the same; it is not drawing")

        mine = [item for item in self.multiworld.itempool if item.player == self.player]
        self.assertEqual(
            len(mine),
            len(self.world._locations_in_play()),
            "a world submits as many items as it has locations",
        )
        by_name: dict[str, int] = {}
        for item in mine:
            by_name[item.name] = by_name.get(item.name, 0) + 1

        for name, count in by_name.items():
            if name in TOP_UP or name in SHARED or name == LADDER:
                continue
            self.assertEqual(
                count, 1, f"{name} was submitted {count} times to fill the world out"
            )
        # The ladder's own item is the other exception, and for the opposite
        # reason to the shared ones: how many there are is not a roll but a
        # count, and it is the ladder's length plus the spares asked for.
        self.assertEqual(
            by_name.get(LADDER, 0),
            self.world._count(ITEMS_BY_NAME[LADDER]),
            "the world submitted a different number of level unlocks than its settings ask for",
        )
        topped_up = {name: count for name, count in by_name.items() if name in TOP_UP}
        self.assertGreater(sum(topped_up.values()), 0, "nothing filled the leftovers")
        # And the pool a real seed gets is varied, not one noise over and over.
        # The draw above is checked in isolation; this is the same claim about
        # what `create_items` actually built.
        self.assertGreater(
            len(topped_up),
            1,
            f"every leftover in this seed is {next(iter(topped_up), None)}",
        )

        # The shared items are exempt above because how many of each there are
        # is a roll. What is not a roll is how many there are altogether: the
        # setting says so, and a world that submitted a different number would
        # be handing the player a different game than they asked for.
        self.assertEqual(
            sum(by_name.get(name, 0) for name in SHARED),
            self.world.options.inventory_items.value,
            "the world submitted a different number of bonus items than were asked for",
        )
        # And every one of the four has to be able to come up, or a kind of
        # item would be in the table and never in anybody's game.
        self.assertGreater(len(SHARED), 1, "nothing is sharing a total, so this checks nothing")

    def test_a_shallow_chain_is_open_to_anybody_and_a_deep_one_is_not(self) -> None:
        # A chain up to the reliable depth is made on whatever board is in
        # front of you, and the opening one is in front of everybody.
        reliable = GAME_DATA["reliable_chain"]
        for length in range(GAME_DATA["shortest_chain"], reliable + 1):
            self.assertTrue(self.can_reach_location(f"{length} Chain"))

        # Past that it asks for a rocket and for something to open the board
        # up with. Every length used to be reachable from nothing, and this
        # world believed it: a real seed put a Rocket behind an eleven chain
        # and a level unlock behind a twelve, both in the opening sphere, on
        # a board a bare playthrough reaches one time in ten.
        deep = range(reliable + 1, GAME_DATA["longest_chain"] + 1)
        for length in deep:
            self.assertFalse(
                self.can_reach_location(f"{length} Chain"),
                f"a {length} chain is offered to a run holding nothing",
            )

        # A rocket on its own is not enough, and neither is an opener on its
        # own: the rule wants both halves.
        self.collect_by_name("Rocket")
        for length in deep:
            self.assertFalse(
                self.can_reach_location(f"{length} Chain"),
                f"a {length} chain came with a rocket and nothing to open the board",
            )
        self.collect_by_name("Cross Clear")
        for length in deep:
            self.assertTrue(
                self.can_reach_location(f"{length} Chain"),
                f"a {length} chain will not open to a rocket and a cross",
            )

    def test_both_line_clears_are_the_other_way_into_a_deep_chain(self) -> None:
        # The rule takes a cross *or* both line clears, so the pair has to work
        # on its own. A rule true of only one of its branches would be true on
        # some seeds and false on others.
        deep = range(GAME_DATA["reliable_chain"] + 1, GAME_DATA["longest_chain"] + 1)
        self.collect_by_name(["Rocket", "Horizontal Line Clear"])
        for length in deep:
            self.assertFalse(
                self.can_reach_location(f"{length} Chain"),
                f"a {length} chain took one line clear where it asks for both",
            )
        self.collect_by_name("Vertical Line Clear")
        for length in deep:
            self.assertTrue(
                self.can_reach_location(f"{length} Chain"),
                f"a {length} chain will not open to a rocket and both line clears",
            )

    def test_an_item_count_that_points_at_a_setting_resolves(self) -> None:
        # How many of an item the pool holds may be written as a pointer at
        # the setting that decides rather than as a number, because the
        # apworld is generated once and read by everybody.
        #
        # No item uses it at the moment: the ones with a count have a number,
        # and the ones without share a total, which is a different shape. The
        # resolver still has to work, because the settings that need it are
        # the next ones in, and an unused path that nothing checks is one that
        # breaks quietly. So this asks it directly, with a pointer built here
        # rather than one taken from the tables.
        self.assertEqual(self.world._count(ITEMS_BY_NAME["Rainbow"]), 1)
        self.assertEqual(self.world._count(ITEMS_BY_NAME["Level 4 Moves Upgrade"]), 1)

        goal = next(setting for setting in SETTINGS if setting["key"] == "goal")
        pointer = {"resolver": "FromOption", "option": goal["ap_class"], "field": "value"}
        self.assertEqual(
            self.world._count({"name": "made up", "count": pointer}),
            self.world.options.goal.value,
            "a count did not follow its pointer to the setting",
        )

    def test_the_items_that_share_a_total_split_it(self) -> None:
        # Four kinds of bonus item and one setting saying how many there are
        # altogether. Which kind each one is comes out of a draw, so what can
        # be asked of the split is that it adds up and that it stays put: the
        # pool is counted more than once, and how many items there are decides
        # which locations this world has at all. A split that answered
        # differently the second time would build a world around one set of
        # places and fill a different one.
        wanted = self.world.options.inventory_items.value
        self.assertGreater(wanted, 0, "the default run asks for no bonus items")

        drawn = self.world._shares()
        self.assertEqual(sorted(drawn), sorted(SHARED))
        self.assertEqual(sum(drawn.values()), wanted, "the split does not add up to the total")
        self.assertEqual(drawn, self.world._shares(), "the split was rolled twice")

    def test_the_goal_is_the_end_of_the_ladder(self) -> None:
        # Beaten with everything, and not before. A goal that asks for nothing
        # would pass the first half of this and leave the generator looking at
        # a game already won: an empty playthrough, no spheres, and every item
        # in the world optional. That is what clearing the last level would
        # be, since clearing a level asks for no items at all.
        self.assertBeatable(False)
        self.collect_all_but([])
        self.assertBeatable(True)


class TestTheFloorWinsWhenItIsHigher(TwiddlyGemsTestBase):
    """A floor above what the pool actually needs.

    The setting and the derived number are both inputs to one `max`, and the
    game runs that same `max` on its own side and refuses to play a seed whose
    answer differs from its own. So the case where the floor is the larger of
    the two has to come out the same on both sides, or asking for more gems
    than a run needs would be a seed nobody could connect to.
    """

    options = {"ap_gems": 9, "inventory_items": 0}

    def test_the_setting_wins_and_the_slot_data_says_so(self) -> None:
        # Nothing to place, so the derived need is nothing, so the floor is the
        # whole of the answer.
        self.assertEqual(self.world._ap_gems_per_level(), 9)
        self.assertEqual(self.world.fill_slot_data()["ap_gems_per_level"], 9)
        in_play = [at for at in self.world._locations_in_play() if "gem_index" in at]
        self.assertEqual(len(in_play), len(LEVELS) * 9)


class TestNothingBehindTheMarks(TwiddlyGemsTestBase):
    """A run that asked for nothing worth finding behind silver and gold.

    `WorldTestBase` fills a real multiworld in `setUp`, so every test in this
    class only runs at all because the fill succeeded. That is most of the
    point: shutting the marks takes thirty-two locations away from exactly the
    items that need one, and without the engine raising the Archipelago gem
    floor to match there would be forty-nine such items and forty-seven places,
    and generation would refuse the seed rather than deal a worse one.
    """

    options = {"exclude_gold_and_silver": "on"}

    def test_every_mark_is_excluded(self) -> None:
        marks = [
            location
            for location in self.multiworld.get_locations(self.player)
            if location.name.endswith(("Silver", "Gold"))
        ]
        self.assertEqual(len(marks), len(LEVELS) * 2, "a mark went missing from the world")
        for location in marks:
            self.assertEqual(
                location.progress_type,
                LocationProgressType.EXCLUDED,
                f"{location.name} is not excluded, so the fill may still hide progress there",
            )

    def test_nothing_worth_finding_ended_up_on_one(self) -> None:
        # What `EXCLUDED` promises, checked against the fill that just ran
        # rather than trusted. Filler is allowed and expected.
        for location in self.multiworld.get_locations(self.player):
            if not location.name.endswith(("Silver", "Gold")):
                continue
            item = location.item
            if item is None:
                continue
            self.assertFalse(
                item.advancement or item.useful,
                f"{location.name} is holding {item.name}, which this run asked it not to",
            )

    def test_the_gem_floor_rose_to_cover_them(self) -> None:
        # The locations have to come from somewhere, and gems are the only
        # thing the world can make more of. Counted rather than asserted
        # against a number: what has to hold is that everything which may not
        # sit on a mark has a place that will take it.
        important = sum(
            1
            for item in self.multiworld.itempool
            if item.player == self.player and (item.advancement or item.useful)
        )
        room = sum(
            1
            for location in self.multiworld.get_locations(self.player)
            if location.progress_type != LocationProgressType.EXCLUDED
        )
        self.assertGreaterEqual(
            room,
            important,
            f"{important} items may not sit on a mark and only {room} places will take them",
        )


class TestTheMarksAreOpenedAgain(TwiddlyGemsTestBase):
    """A run that turned the marks back on, which is how scores get played for.

    The other side of the default, and the one nothing covered once shutting
    them became what a silent yaml gets: a mark that is excluded whatever the
    setting says would pass every test in the class above.
    """

    options = {"exclude_gold_and_silver": "off"}

    def test_a_mark_is_a_place_like_any_other(self) -> None:
        marks = [
            location
            for location in self.multiworld.get_locations(self.player)
            if location.name.endswith(("Silver", "Gold"))
        ]
        self.assertEqual(len(marks), len(LEVELS) * 2, "a mark went missing from the world")
        for location in marks:
            self.assertEqual(
                location.progress_type,
                LocationProgressType.DEFAULT,
                f"{location.name} is excluded in a run that asked for them to be open",
            )


class TestGemsTurnedUp(TwiddlyGemsTestBase):
    """Asked for more gems than the default, which is a bigger world."""

    options = {"ap_gems": 6}

    def test_the_world_grows_with_the_setting(self) -> None:
        self.assertEqual(self.world._ap_gems_per_level(), 6)
        in_play = [at for at in self.world._locations_in_play() if "gem_index" in at]
        self.assertEqual(len(in_play), len(LEVELS) * 6)
        self.world.get_location("Level 1 AP Gem 6")
        with self.assertRaises(KeyError):
            self.world.get_location("Level 1 AP Gem 7")


class TestNoGems(TwiddlyGemsTestBase):
    """Asked for none, which is a thing a run can have only with its marks open.

    The setting is a floor rather than a count, and shutting the marks puts a
    floor of two under it: the items that may not sit on a mark have to go
    somewhere. So none is available to a run that also wants its marks to hold
    things, and this is that run.
    """

    options = {"ap_gems": 0, "exclude_gold_and_silver": "off"}

    def test_a_run_can_ask_for_none(self) -> None:
        self.assertEqual(self.world._ap_gems_per_level(), 0)
        self.assertEqual(
            [at for at in self.world._locations_in_play() if "gem_index" in at], []
        )
        # And the seed is still one that can be generated and finished: the
        # items have to fit in what is left.
        self.assertBeatable(False)
        self.collect_all_but([])
        self.assertBeatable(True)


class TestTheLadderOpensByItem(TwiddlyGemsTestBase):
    """Progressive level unlock, which is the other way to climb the ladder.

    The setting that changes the shape of the world most: with it on, every
    level past the first is behind a count of one item, so a generator has a
    real ladder to fill along instead of a game that is open from the start.
    """

    options = {"progressive_levels": "on"}

    def _unlocks(self) -> list:
        """The copies in the pool, to be collected one at a time.

        `collect_by_name` takes every copy of a name at once, which is the
        wrong tool for a progressive item: it would open the whole ladder in
        one call and every assertion below would pass whatever the rules said.
        """
        return [
            item
            for item in self.multiworld.itempool
            if item.name == "Progressive Level Unlock"
        ]

    def test_a_level_is_shut_until_its_unlocks_turn_up(self) -> None:
        copies = self._unlocks()
        self.assertTrue(self.can_reach_location("Level 1 Clear"))
        self.assertFalse(self.can_reach_location("Level 2 Clear"))
        self.collect(copies[0])
        self.assertTrue(self.can_reach_location("Level 2 Clear"))
        self.assertFalse(self.can_reach_location("Level 3 Clear"))
        self.collect(copies[1])
        self.assertTrue(self.can_reach_location("Level 3 Clear"))

    def test_the_gems_on_a_level_are_shut_with_it(self) -> None:
        # A gem is collected by playing its level, so it asks for what playing
        # that level asks for. A run that could reach one on a level it cannot
        # play would be a seed with an item nobody can take.
        self.assertFalse(self.can_reach_location("Level 2 AP Gem 1"))
        self.collect(self._unlocks()[0])
        self.assertTrue(self.can_reach_location("Level 2 AP Gem 1"))

    def test_the_pool_holds_the_ladder_and_its_spares(self) -> None:
        # One per level past the first, plus the spares the setting asks for:
        # a fifth of twelve is 2.4, which is two.
        item = ITEMS_BY_NAME["Progressive Level Unlock"]
        needed = len(LEVELS) - 1
        self.assertEqual(self.world._count(item), needed + round(needed * 0.2))
        held = [
            name
            for name in self.multiworld.itempool
            if name.name == "Progressive Level Unlock"
        ]
        self.assertEqual(len(held), self.world._count(item))
        # Every copy counts in logic, as every copy opens a level in play, so a
        # tracker counting them by name agrees with the generator. Only the
        # spares are left where the fill put them by progression balancing.
        self.assertTrue(all(copy.advancement for copy in held))
        skipped = [copy for copy in held if copy.classification & ItemClassification.skip_balancing]
        self.assertEqual(len(skipped), len(held) - needed)

    def test_a_seed_is_still_finishable(self) -> None:
        self.assertBeatable(False)
        self.collect_all_but([])
        self.assertBeatable(True)


class TestTheLadderOpensByClearing(TwiddlyGemsTestBase):
    """The other way round, which holds none of that item at all."""

    options = {"progressive_levels": "off"}

    def test_nothing_is_dealt_an_item_it_cannot_use(self) -> None:
        self.assertEqual(self.world._count(ITEMS_BY_NAME[LADDER]), 0)
        self.assertNotIn(LADDER, [item.name for item in self.multiworld.itempool])


class TestTheBonusItemsAreWeighted(TwiddlyGemsTestBase):
    """One kind asked for far more often than the other three.

    The weights are relative and nothing else: what they decide is each kind's
    share of a total the other setting names. A file that wants mostly rockets
    says so by making that line bigger than the rest.
    """

    options = {
        "inventory_items": 20,
        "inventory_item_chance": {
            "rocket": 1000,
            "rainbow": 1,
            "cross_clear": 1,
            "rocket_cluster": 1,
        },
    }

    def test_the_heavy_kind_takes_most_of_the_total(self) -> None:
        held = [item.name for item in self.multiworld.itempool if item.name in SHARED]
        self.assertEqual(len(held), 20, "the total is the other setting's business")
        rockets = [name for name in held if name == "Inventory Item: Rocket"]
        self.assertGreater(
            len(rockets),
            len(held) // 2,
            f"a kind weighted a thousand to one took {len(rockets)} of {len(held)}",
        )


class TestNoBonusItemsAtAll(TwiddlyGemsTestBase):
    """Every weight at nothing, which is how a file asks for none of them.

    The one answer a weighted draw cannot give on its own: a total of zero is
    not an even chance again, it is no item. Both sides stop in the same
    place, the engine in `inventory_pool` and this world in `_shares`.
    """

    options = {
        "inventory_items": 10,
        "inventory_item_chance": {
            "rocket": 0,
            "rainbow": 0,
            "cross_clear": 0,
            "rocket_cluster": 0,
        },
    }

    def test_none_of_them_are_in_the_world(self) -> None:
        held = [item.name for item in self.multiworld.itempool if item.name in SHARED]
        self.assertEqual(held, [], "a run that weighted every kind at nothing got some anyway")
        # And the world is still a world: it submits as many items as it has
        # places, with filler where the bonus items would have been.
        self.assertEqual(
            len([item for item in self.multiworld.itempool if item.player == self.player]),
            len(self.world._locations_in_play()),
        )

    def test_a_seed_is_still_finishable(self) -> None:
        self.collect_all_but([])
        self.assertBeatable(True)


class TestFalseIsAWayToSayOff(TwiddlyGemsTestBase):
    """A two-value setting written the way a player would write it.

    It is a Toggle rather than a Choice of two for exactly this: a yaml that
    says `false` should mean off, and so should `no` and `0`. A Choice would
    take only the words the engine happened to write down, and `false` would
    be an error on a line nobody can see the fault in.
    """

    options = {"progressive_levels": False}

    def test_it_reads_as_off(self) -> None:
        self.assertEqual(self.world.options.progressive_levels.value, 0)
        self.assertEqual(self.world._count(ITEMS_BY_NAME[LADDER]), 0)
        # And the ladder opens by clearing, which shows as the teaching half
        # being open to a run holding nothing. That is what off means, and it
        # is not true of the default.
        #
        # Only the teaching half: what the setting changes is how a level is
        # reached, not what clearing it takes, so the gate above the fifth
        # level is untouched by it.
        for index in range(1, FIRST_GATED_LEVEL + 1):
            self.assertTrue(self.can_reach_location(f"Level {index} Clear"))
        self.assertFalse(
            self.can_reach_location(f"Level {FIRST_GATED_LEVEL + 1} Clear"),
            "turning the ladder setting off also opened the levels that want a special",
        )


class TestClearingIsTheGoal(TwiddlyGemsTestBase):
    """The goal that asks for the least, on a ladder that opens by clearing.

    These two settings together used to make a world with nothing at all to
    find: clearing asked for no items and the ladder asked for none either, so
    a run was beatable the moment it started and every item in it was optional.

    It is not that any more, and this is where that shows. The top of the
    ladder wants all five specials whatever else is turned down, so the most
    relaxed slot anybody can ask for still has five things in it that have to
    be found. Which is the point of the gate: there is no longer a way to
    configure this game into having no progression.
    """

    options = {"goal": "clear_last_level", "progressive_levels": "off"}

    def test_the_specials_are_the_floor_under_every_other_setting(self) -> None:
        self.assertBeatable(False)
        self.collect_by_name(UNLOCKS)
        self.assertBeatable(True)


class TestClearingIsTheGoalOnAnItemLadder(TwiddlyGemsTestBase):
    """The same goal with the ladder opening by item, which is the default.

    The ladder is what makes this goal a goal. Reaching the last level means
    holding every unlock below it, so a generator has something to place and a
    playthrough has spheres, where the pair above has neither.
    """

    options = {"goal": "clear_last_level"}

    def test_the_ladder_and_the_specials_are_both_what_it_asks_for(self) -> None:
        self.assertBeatable(False)
        # The ladder alone reaches the top level and cannot clear it.
        self.collect_by_name(LADDER)
        self.assertBeatable(False)
        self.collect_by_name(UNLOCKS)
        self.assertBeatable(True)


class TestSilverOnTheLastLevelIsTheGoal(TwiddlyGemsTestBase):
    """Silver asks for the level's clear and the five specials, nothing more."""

    options = {"goal": "silver_on_last_level"}

    def test_the_ladder_and_the_specials_are_what_it_asks_for(self) -> None:
        self.assertBeatable(False)
        self.collect_by_name(LADDER)
        self.assertBeatable(False)
        self.collect_by_name(UNLOCKS)
        self.assertTrue(self.can_reach_location(f"Level {len(LEVELS)} Silver"))
        self.assertBeatable(True)


class TestSilverEverywhereIsTheGoal(TwiddlyGemsTestBase):
    """Every level's silver, which wants no level's moves upgrade, unlike gold."""

    options = {"goal": "silver_on_every_level"}

    def test_it_wants_no_moves_upgrades(self) -> None:
        self.collect_by_name(LADDER)
        self.assertBeatable(False)
        self.collect_by_name(UNLOCKS)
        self.assertBeatable(True)
        self.assertFalse(
            self.can_reach_location(f"Level {len(LEVELS)} Gold"),
            "gold was reachable without the moves upgrade, so this shows nothing about silver",
        )


class TestGoldEverywhereIsTheGoal(TwiddlyGemsTestBase):
    """And the other end, which wants everything the world has."""

    options = {"goal": "gold_on_every_level"}

    def test_it_wants_more_than_the_last_level(self) -> None:
        # Gold on the last level is not enough when every level wants one, so
        # the branches of the goal rule are doing their own work rather than
        # all collapsing onto the same thing.
        self.collect_by_name(LADDER)
        self.collect_by_name(UNLOCKS)
        self.collect_by_name(f"Level {len(LEVELS)} Moves Upgrade")
        self.assertTrue(self.can_reach_location(f"Level {len(LEVELS)} Gold"))
        self.assertBeatable(False)
        self.collect_all_but([])
        self.assertBeatable(True)


class TestWhatTheGameIsTold(TwiddlyGemsTestBase):
    """The slot data, which is everything a client needs and nothing it keeps.

    A browser has no memory of a seed it has never seen, and should need none
    for a seed it has. Whatever is missing here is something the player would
    have to be asked for or something a client would have to write down, and
    both of those are ways to be wrong later.
    """

    options: dict = {}

    def test_every_setting_crosses_the_wire(self) -> None:
        # By the engine's keys, one per line of its own settings table, so a
        # client can walk that table and set each one without knowing what any
        # of them mean. A setting the engine grows later has to arrive here on
        # its own or that stops being true.
        sent = self.world.fill_slot_data()["options"]
        expected = set()
        for setting in SETTINGS:
            if setting["kind"] == "weights":
                expected.update(weight["key"] for weight in setting["weights"])
            else:
                expected.add(setting["key"])
        self.assertEqual(set(sent), expected)
        self.assertTrue(all(isinstance(value, int) for value in sent.values()))

    def test_the_settings_sent_are_the_ones_the_world_was_built_with(self) -> None:
        sent = self.world.fill_slot_data()["options"]
        self.assertEqual(sent["goal"], self.world.options.goal.value)
        self.assertEqual(sent["progressive_levels"], 1, "the default is an item ladder")
        # Sent always, because a seed that leaves it out is read as one rolled
        # before it existed, and played with every check counting.
        self.assertEqual(sent["earned_progress_only"], 1, "the default counts only earned progress")
        # And the weights, which are one option here and four settings there.
        self.assertEqual(sent["rocket"], 50)
        self.assertEqual(sent["rocket_cluster"], 50)

    def test_the_gems_a_level_carries_are_sent_as_well_as_derivable(self) -> None:
        # Sent on purpose although both sides can work it out, because the two
        # working it out differently is a silent failure: the board would spawn
        # gems for locations this seed does not have.
        data = self.world.fill_slot_data()
        self.assertEqual(data["ap_gems_per_level"], self.world._ap_gems_per_level())

    def test_the_ladder_is_named(self) -> None:
        self.assertEqual(self.world.fill_slot_data()["levels"], LEVELS)

    def test_the_seed_says_which_generator_built_it(self) -> None:
        # The first thing the game reads and the first thing it can refuse on.
        # Everything else in here is integers whose meaning is settled
        # elsewhere, and this is the only thing that says which elsewhere.
        data = self.world.fill_slot_data()
        self.assertIn("generator", data)
        self.assertIsInstance(data["generator"], int)
        self.assertEqual(data["generator"], GAME_DATA["generator"])


class TestWhatAnUnusualSlotIsTold(TwiddlyGemsTestBase):
    """The same, for a run that asked for something other than the defaults.

    The pair matters more than either alone: a slot data built out of the
    defaults rather than out of this run's settings would pass every check
    above and none of these.
    """

    options = {
        "goal": "gold_on_every_level",
        "ap_gems": 4,
        "ap_gem_odds": 70,
        "progressive_levels": False,
        "inventory_items": 12,
        "inventory_item_chance": {"rocket": 200, "rainbow": 0},
    }

    def test_it_is_told_what_this_run_asked_for(self) -> None:
        sent = self.world.fill_slot_data()["options"]
        self.assertEqual(sent["goal"], 3)
        self.assertEqual(sent["ap_gems"], 4)
        self.assertEqual(sent["ap_gem_odds"], 70)
        self.assertEqual(sent["progressive_levels"], 0)
        self.assertEqual(sent["inventory_items"], 12)

    def test_a_weight_left_out_of_the_file_is_sent_as_nothing(self) -> None:
        # Naming some of the lines is how a file asks for only those kinds, so
        # the two that were left out are zero rather than the default. The run
        # was built that way; what it is told has to say the same.
        sent = self.world.fill_slot_data()["options"]
        self.assertEqual(sent["rocket"], 200)
        self.assertEqual(sent["rainbow"], 0)
        self.assertEqual(sent["cross_clear"], 0, "a line nobody wrote came back as the default")
        self.assertEqual(sent["rocket_cluster"], 0)

    def test_the_gem_count_sent_is_this_run_s_own(self) -> None:
        data = self.world.fill_slot_data()
        self.assertEqual(data["ap_gems_per_level"], 4)


class TestNoTrapsByDefault(TwiddlyGemsTestBase):
    """A run that said nothing about traps carries none."""

    def test_the_pool_holds_no_traps(self) -> None:
        mine = [item for item in self.multiworld.itempool if item.player == self.player]
        self.assertTrue(TRAPS, "the engine named no traps, so this checks nothing")
        self.assertEqual(
            [item.name for item in mine if item.name in TRAPS],
            [],
            "a run that asked for no traps was given some",
        )


class TestEveryLeftoverIsATrap(TwiddlyGemsTestBase):
    """At a hundred percent, traps take every leftover and nothing else.

    `WorldTestBase` fills a real multiworld in `setUp`, so reaching any
    assertion here means the fill succeeded with traps in place of all the
    filler. That is most of the point: a trap must not take a place a real
    item needed.
    """

    options = {"trap_percent": 100}

    def test_the_traps_replaced_the_filler_rather_than_adding_to_it(self) -> None:
        mine = [item for item in self.multiworld.itempool if item.player == self.player]
        # The length is the claim: a pool as long as the location list means
        # nothing was pushed out to make room.
        self.assertEqual(len(mine), len(self.world._locations_in_play()))

        names = [item.name for item in mine]
        self.assertGreater(len([n for n in names if n in TRAPS]), 0, "no traps were placed")
        self.assertEqual(
            [n for n in names if n in TOP_UP],
            [],
            "filler survived in a run where every leftover should be a trap",
        )

    def test_they_are_classified_as_traps(self) -> None:
        # What colors them in a feed and what tells Archipelago it may put one
        # where nobody has to go.
        mine = [item for item in self.multiworld.itempool if item.player == self.player]
        for item in mine:
            if item.name in TRAPS:
                self.assertTrue(item.trap, f"{item.name} is not classified as a trap")


class TestTheLocationGroups(TwiddlyGemsTestBase):
    """The shorthand a yaml names a whole family of locations by."""

    options: dict = {}

    def test_the_published_names_are_these_six(self) -> None:
        # Pinned rather than counted. These go in the datapackage and into
        # people's yamls, so rewording one breaks every yaml that names it:
        # Archipelago takes the old name for a location it does not have and
        # refuses the whole seed over it.
        self.assertEqual(
            set(LOCATION_GROUPS),
            {
                "All Level Clears",
                "All Silver Clears",
                "All Gold Clears",
                "All Chain Counts",
                "All Match Counts",
                "All AP Gems",
            },
        )

    def test_every_location_is_in_one_of_them(self) -> None:
        # A location in no group is one a yaml can only name in full, which is
        # the thing these exist to spare. One membership each, so the sizes
        # add up to the location table exactly.
        self.assertEqual(
            sum(len(names) for names in LOCATION_GROUPS.values()),
            len(LOCATIONS),
            "a location is in no group, or in two",
        )

    def test_a_yaml_naming_one_gets_every_location_in_it(self) -> None:
        # Through the call a yaml actually goes through. `verify` is where
        # Archipelago swaps a group name for its members, and it is also where
        # a name it does not recognize is refused, so a world that never
        # published its groups raises here rather than quietly excluding
        # nothing.
        option = ExcludeLocations.from_any(["All Match Counts"])
        option.verify(type(self.world), "Tester", PlandoOptions.none)
        self.assertEqual(
            set(option.value),
            LOCATION_GROUPS["All Match Counts"],
            "the group did not expand to exactly the locations in it",
        )
