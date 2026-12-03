#!/usr/bin/env node
// Drives the Archipelago client through a whole conversation, without a server.
//
// The client's job is a state machine over a socket and a set of calls into the
// engine, so that is what this exercises: a stub socket scripted with the
// packets a real server sends, a real wasm session on the other side, and
// assertions about what came back out on the wire and what the run ended up
// holding.
//
// The wire itself is not what this is about. What it checks is the part that
// would be wrong in a way nobody notices: that a reconnection does not double
// the items or spring their traps a second time, that spent things stay spent
// across one, that the same check is never sent twice, and that a seed built
// by a different version is refused rather than played.
//
//   make smoke

import { readFile } from 'node:fs/promises';
import assert from 'node:assert/strict';

import { loadEngine, Consumable, EventKind } from '../web/js/engine.js';
import {
  ArchipelagoClient,
  ClientStatus,
  MemoryCache,
  State,
  addressesFor,
  roomFromLink,
  GAME,
} from '../web/js/archipelago.js';

const path = process.argv[2] ?? 'web/twiddlygems.wasm';

// The engine module is loaded through `fetch`, which node has, but not from a
// file path. A tiny shim keeps the front end's own loader in play rather than
// instantiating the module a second way here, which would test a path the
// browser never takes.
const bytes = await readFile(path);
globalThis.fetch = async () => new Response(bytes, { headers: { 'content-type': 'application/wasm' } });
// The client reaches for these to remember a uuid between visits. Failing to
// is a supported outcome, but the warning it prints is noise in a test.
globalThis.window = { localStorage: { getItem: () => null, setItem: () => {} } };

/** A socket that goes nowhere, with everything the client listens for. */
class StubSocket {
  constructor(url) {
    this.url = url;
    this.readyState = 1;
    this.sent = [];
    this.listeners = new Map();
    // Opened on the next turn of the loop, the way a real one would be: the
    // client attaches its handlers after the call returns.
    queueMicrotask(() => this.fire('open', {}));
  }

  addEventListener(kind, handler) {
    this.listeners.set(kind, [...(this.listeners.get(kind) ?? []), handler]);
  }

  removeEventListener(kind, handler) {
    this.listeners.set(kind, (this.listeners.get(kind) ?? []).filter((it) => it !== handler));
  }

  fire(kind, event) {
    for (const handler of [...(this.listeners.get(kind) ?? [])]) {
      handler(event);
    }
  }

  send(text) {
    this.sent.push(...JSON.parse(text));
  }

  close() {
    this.readyState = 3;
    this.fire('close', {});
  }

  /** What the server says back. */
  deliver(...packets) {
    this.fire('message', { data: JSON.stringify(packets) });
  }

  /** Everything of one kind the client has sent, oldest first. */
  ofKind(cmd) {
    return this.sent.filter((packet) => packet.cmd === cmd);
  }

  lastOfKind(cmd) {
    return this.ofKind(cmd).at(-1);
  }
}

/** Lets the client's own promises settle before asserting on what it did. */
const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

const AP = 7_477_000;
const ITEM = {
  ROCKET: AP + 3_000,
  RAINBOW_UNLOCK: AP + 4,
  LEVEL_UNLOCK: AP + 4_000,
  MOVES_1: AP + 1_000,
  // The one trap whose effect can be read off the engine as a number, which
  // is why the trap tests use this one rather than the other two.
  SLOW_TRAP: AP + 5_002,
};

/** A room to connect to, as the server introduces it. */
function roomInfo(checksums = {}) {
  return {
    cmd: 'RoomInfo',
    seed_name: 'test-seed',
    datapackage_checksums: checksums,
    games: Object.keys(checksums),
    password: false,
  };
}

/// The server letting us in. `options` is the slot's yaml as the room sends it
/// back, keyed the way the engine keys it.
///
/// `ap_gems_per_level` is read off the engine before any of those options have
/// been applied, so the settings used here have to be ones that do not move it,
/// or the client refuses the connection over a number this helper got wrong
/// rather than over anything the test is about.
function connected(engine, over = {}, options = {}) {
  // The room's gem count is worked out from the settings the seed was rolled
  // with, so the stub works it out the same way: set them, then ask. Read off
  // a fresh engine instead, it disagrees with the client the moment a setting
  // moves the floor, and the client refuses the seed over numbers that only a
  // test ever disagreed about. The client sets the same values a moment later,
  // which is why doing it here changes nothing it sees.
  for (const option of engine.options) {
    const wanted = options[option.key];
    if (Number.isInteger(wanted)) {
      engine.setOption(option.index, wanted);
    }
  }
  return {
    cmd: 'Connected',
    team: 0,
    slot: 1,
    players: [{ team: 0, slot: 1, name: 'twiddly', alias: 'twiddly' }],
    slot_info: { 1: { name: 'twiddly', game: GAME, type: 1 } },
    checked_locations: [],
    slot_data: {
      generator: engine.generator,
      levels: [],
      options,
      ap_gems_per_level: engine.gemsPerLevel,
    },
    ...over,
  };
}

/** Where the room is, which has to be the same every time to be a reconnect. */
const ROOM = { host: 'localhost', port: 38281, slot: 'twiddly' };

/**
 * Opens a session and walks it as far as being in a room.
 *
 * Every socket it opens is kept, because a reconnection is a second one and
 * what the client said over which of them is the whole question in places.
 */
async function joinARoom({
  cache = new MemoryCache(),
  feed = [],
  over = {},
  options = {},
  watching,
  onReleased,
} = {}) {
  const engine = await loadEngine('unused', 20260920);
  const sockets = [];
  const client = new ArchipelagoClient(engine, {
    cache,
    open: (url) => {
      const made = new StubSocket(url);
      sockets.push(made);
      return made;
    },
    onFeed: (said) => feed.push(said),
    ...(watching ? { watching } : {}),
    ...(onReleased ? { onReleased } : {}),
  });
  await client.connect(ROOM);
  await letUsIn(client, sockets, engine, over, options);
  return { engine, client, sockets, socket: sockets.at(-1) };
}

/** The handshake, over whichever socket the client has opened most recently. */
async function letUsIn(client, sockets, engine, over = {}, options = {}) {
  sockets.at(-1).deliver(roomInfo());
  await settle();
  sockets.at(-1).deliver(connected(engine, over, options));
  await settle();
  return sockets.at(-1);
}

// ---- the address a player types ------------------------------------------

assert.deepEqual(addressesFor('localhost', 38281), [
  'wss://localhost:38281',
  'ws://localhost:38281',
]);
assert.deepEqual(
  addressesFor('ws://localhost', 38281),
  ['ws://localhost:38281'],
  'a typed scheme is taken at its word rather than tried both ways',
);
// The shape a room actually gets shared in, which is the whole of what the
// page asks for now: one field holding an address with its port on it.
assert.deepEqual(
  addressesFor('archipelago.gg:45678', '38281'),
  ['wss://archipelago.gg:45678', 'ws://archipelago.gg:45678'],
  'a port typed into the address lost to one passed alongside it',
);
assert.deepEqual(
  addressesFor('archipelago.gg:45678'),
  ['wss://archipelago.gg:45678', 'ws://archipelago.gg:45678'],
  'an address carrying its own port needs a second argument to be understood',
);
assert.deepEqual(addressesFor('archipelago.gg/', ''), [
  'wss://archipelago.gg',
  'ws://archipelago.gg',
]);

// ---- a room named by a link ----------------------------------------------

assert.equal(roomFromLink('', ''), null);
assert.equal(roomFromLink('?debug', ''), null, 'a link naming no room was read as one');
assert.deepEqual(
  roomFromLink('?host=archipelago.gg&port=38281&name=Player1&password=', ''),
  { host: 'archipelago.gg:38281', slot: 'Player1', password: '', connect: false, search: '', hash: '' },
  'the shape other web games link in was not understood',
);
assert.deepEqual(
  roomFromLink('', '#host=archipelago.gg:38281&name=Player%201&password=hunter2&connect'),
  {
    host: 'archipelago.gg:38281',
    slot: 'Player 1',
    password: 'hunter2',
    connect: true,
    search: '',
    hash: '',
  },
  'a fragment, or a bare connect, was not understood',
);
assert.equal(
  roomFromLink('?host=a:1', '#host=b:2').host,
  'b:2',
  'the query string won over the fragment',
);
assert.equal(roomFromLink('?name=P&connect=0', '').connect, false, 'connect=0 joined anyway');
assert.equal(roomFromLink('?name=P&connect=false', '').connect, false, 'connect=false joined anyway');
assert.equal(roomFromLink('?name=P&connect=1', '').connect, true);
{
  const kept = roomFromLink('?debug&host=a:1&password=x', '#name=P&other=1');
  assert.equal(kept.search, 'debug', 'tidying the address dropped a key that is not ours');
  assert.equal(kept.hash, 'other=1', 'tidying the fragment dropped a key that is not ours');
}

// ---- the handshake --------------------------------------------------------

{
  const { client, socket, engine } = await joinARoom();
  assert.equal(client.state, State.PLAYING, 'the client never got into the room');

  const hello = socket.lastOfKind('Connect');
  assert.equal(hello.game, GAME);
  assert.equal(hello.name, 'twiddly');
  assert.equal(hello.items_handling, 0b111, 'we must be sent our own items too');
  assert.equal(hello.slot_data, true, 'without slot data the run cannot be set up');

  // The placement is the server's now, so clearing a level must pay nothing.
  assert.equal(engine.wasm.tg_goal_met(engine.handle), 0);
  assert.ok(socket.ofKind('Get').length === 1, 'the spent counts were never asked for');
  assert.ok(socket.ofKind('SetNotify').length === 1, 'another window spending one would go unnoticed');
}

// ---- the datapackage ------------------------------------------------------

{
  // Nothing cached: the client has to ask, and has to wait for the answer
  // before it authenticates, or it would have no names to show.
  const cache = new MemoryCache();
  const engine = await loadEngine('unused', 7);
  let socket = null;
  const client = new ArchipelagoClient(engine, { cache, open: (url) => (socket = new StubSocket(url)) });
  await client.connect({ host: 'localhost', port: 38281, slot: 'twiddly' });
  socket.deliver(roomInfo({ [GAME]: 'abc', Other: 'def' }));
  await settle();

  const asked = socket.lastOfKind('GetDataPackage');
  assert.deepEqual(asked.games.sort(), [GAME, 'Other'].sort(), 'it asked for the wrong games');
  assert.equal(socket.ofKind('Connect').length, 0, 'it authenticated before it had the names');

  socket.deliver({
    cmd: 'DataPackage',
    data: {
      games: {
        [GAME]: { checksum: 'abc', item_name_to_id: { Rocket: 10 }, location_name_to_id: {} },
        Other: { checksum: 'def', item_name_to_id: {}, location_name_to_id: { Chest: 20 } },
      },
    },
  });
  await settle();
  assert.equal(socket.ofKind('Connect').length, 1, 'it never authenticated');
  assert.equal(await cache.read(GAME).then((it) => it.checksum), 'abc', 'nothing was cached');

  // And now that it is cached, a fresh client with the same checksums asks for
  // nothing at all and goes straight to saying hello.
  const second = await loadEngine('unused', 7);
  let reused = null;
  const again = new ArchipelagoClient(second, { cache, open: (url) => (reused = new StubSocket(url)) });
  await again.connect({ host: 'localhost', port: 38281, slot: 'twiddly' });
  reused.deliver(roomInfo({ [GAME]: 'abc', Other: 'def' }));
  await settle();
  assert.equal(reused.ofKind('GetDataPackage').length, 0, 'it re-fetched a datapackage it had');
  assert.equal(reused.ofKind('Connect').length, 1);

  // A checksum that has moved is the one case that must be fetched again.
  const third = await loadEngine('unused', 7);
  let moved = null;
  const changed = new ArchipelagoClient(third, { cache, open: (url) => (moved = new StubSocket(url)) });
  await changed.connect({ host: 'localhost', port: 38281, slot: 'twiddly' });
  moved.deliver(roomInfo({ [GAME]: 'abc', Other: 'CHANGED' }));
  await settle();
  assert.equal(moved.ofKind('GetDataPackage').length, 1, 'a game whose checksum moved was not refetched');
  assert.deepEqual(moved.lastOfKind('GetDataPackage').games, ['Other'], 'the game that had not changed was refetched too');
}

// ---- items, and the reconnection that must not double them ----------------

{
  const { engine, client, socket } = await joinARoom();
  const sent = (id, index) => ({ cmd: 'ReceivedItems', index, items: [{ item: id, location: 1, player: 1, flags: 0 }] });

  // The server's opening list: two level unlocks and three rockets.
  socket.deliver({
    cmd: 'ReceivedItems',
    index: 0,
    items: [
      { item: ITEM.LEVEL_UNLOCK, location: 1, player: 1, flags: 1 },
      { item: ITEM.LEVEL_UNLOCK, location: 2, player: 1, flags: 1 },
      { item: ITEM.ROCKET, location: 3, player: 1, flags: 2 },
      { item: ITEM.ROCKET, location: 4, player: 1, flags: 2 },
      { item: ITEM.ROCKET, location: 5, player: 1, flags: 2 },
    ],
  });
  socket.deliver({ cmd: 'Retrieved', keys: { [`${GAME}_spent_${Consumable.ROCKET}_0_1`]: 0 } });
  await settle();
  assert.equal(engine.unlocked, 3, 'the ladder did not open by item');
  assert.equal(engine.consumables(Consumable.ROCKET), 3);

  // One more arrives while playing, which needs no arithmetic at all.
  socket.deliver(sent(ITEM.ROCKET, 5));
  await settle();
  assert.equal(engine.consumables(Consumable.ROCKET), 4, 'an item that arrived mid-run went missing');

  // The player fires two. The server is told, rather than this being written
  // down here, so another browser would see it.
  client.spend(Consumable.ROCKET);
  client.spend(Consumable.ROCKET);
  const spend = socket.lastOfKind('Set');
  assert.equal(spend.key, `${GAME}_spent_${Consumable.ROCKET}_0_1`);
  assert.deepEqual(spend.operations, [{ operation: 'add', value: 1 }], 'a total would race another window');
  assert.equal(spend.default, 0);

  // Now the reconnection, which is the whole point. The server resends its
  // whole list from the beginning, and it still thinks it sent four rockets,
  // because it has no idea any were fired.
  socket.deliver({
    cmd: 'ReceivedItems',
    index: 0,
    items: [
      { item: ITEM.LEVEL_UNLOCK, location: 1, player: 1, flags: 1 },
      { item: ITEM.LEVEL_UNLOCK, location: 2, player: 1, flags: 1 },
      { item: ITEM.ROCKET, location: 3, player: 1, flags: 2 },
      { item: ITEM.ROCKET, location: 4, player: 1, flags: 2 },
      { item: ITEM.ROCKET, location: 5, player: 1, flags: 2 },
      { item: ITEM.ROCKET, location: 6, player: 1, flags: 2 },
    ],
  });
  socket.deliver({ cmd: 'Retrieved', keys: { [`${GAME}_spent_${Consumable.ROCKET}_0_1`]: 2 } });
  await settle();
  assert.equal(engine.unlocked, 3, 'the resent list opened the ladder twice over');
  assert.equal(
    engine.consumables(Consumable.ROCKET),
    2,
    'a reconnection handed back rockets the player had already fired',
  );
}

// ---- the feed comes from the server, so a reconnection is quiet -----------

{
  const feed = [];
  const { socket } = await joinARoom({ feed });
  socket.deliver({
    cmd: 'ReceivedItems',
    index: 0,
    items: [{ item: ITEM.RAINBOW_UNLOCK, location: 1, player: 1, flags: 1 }],
  });
  await settle();
  assert.equal(feed.length, 0, 'the items themselves wrote to the feed, so a resync would replay it');

  socket.deliver({
    cmd: 'PrintJSON',
    type: 'ItemSend',
    receiving: 1,
    item: { item: ITEM.RAINBOW_UNLOCK, location: 1, player: 1, flags: 1 },
    data: [
      { type: 'player_id', text: '1' },
      { text: ' found their ' },
      { type: 'item_id', text: String(ITEM.RAINBOW_UNLOCK), player: 1, flags: 1 },
    ],
  });
  await settle();
  assert.equal(feed.length, 1, 'the server said something and nothing reached the feed');
  assert.equal(feed[0].type, 'ItemSend');
  assert.equal(feed[0].mine, true, 'an item for us was not marked as ours');
  assert.equal(feed[0].parts[0].text, 'twiddly', 'a player id was not resolved to a name');
  assert.equal(feed[0].parts[0].you, true);
  assert.equal(feed[0].parts[2].flags, 1, 'what the item is worth was dropped');
}

// ---- checks go out once, not every frame ----------------------------------

{
  const { engine, client, socket } = await joinARoom();
  // Nothing checked yet, so polling a hundred frames must say nothing at all.
  for (let i = 0; i < 100; i += 1) {
    client.poll();
  }
  assert.equal(socket.ofKind('LocationChecks').length, 0, 'an idle frame sent a packet');

  // Play until something gets checked, then poll hard. A location checks on
  // every frame a board sits won, so this is exactly the case that goes wrong.
  const hint = engine.hint();
  engine.swap(...hint);
  for (let i = 0; i < 600; i += 1) {
    engine.update(16);
    client.poll();
  }
  const packets = socket.ofKind('LocationChecks');
  assert.ok(engine.checkedCount > 0, 'nothing got checked, so this proves nothing');
  const ids = packets.flatMap((packet) => packet.locations);
  assert.equal(new Set(ids).size, ids.length, 'the same location was sent more than once');
  assert.equal(ids.length, engine.checkedCount, 'what was sent is not what was checked');
  assert.ok(ids.every((id) => id >= AP), 'a location went out without the multiworld offset');
}

// ---- a goal the room hands over, rather than one the board earns ----------
//
// `!collect` checks the locations holding this player's own items, our own
// world among them, so a room can hand back the last level's clear to a run
// that never played it. The goal is a rule over the locations a run has
// reached, so that run has finished, and the room has to be told: a player
// whose goal nobody sends is one the multiworld waits on forever.
//
// That is a run that counts every check: a seed that does not name
// `earned_progress_only`, which is how a generator 1 seed reads. The other
// way is the section after this one.
{
  // Clearing the last level, which is the goal that one location settles.
  const { engine, client, socket } = await joinARoom({ options: { goal: 0 } });
  const told = () =>
    socket.ofKind('StatusUpdate').filter((packet) => packet.status === ClientStatus.GOAL);
  assert.ok(!engine.goalMet, 'the run was finished before it had done anything');
  client.poll();
  assert.equal(told().length, 0, 'a run that has not finished announced that it had');

  const last = engine.levelCount - 1;
  socket.deliver({ cmd: 'RoomUpdate', checked_locations: [AP + last] });
  await settle();
  assert.ok(engine.goalMet, 'the last level was handed over and the run is not finished');

  client.poll();
  assert.equal(told().length, 1, 'the room was never told the run had finished');
  // And once, however long the tab is left open on a finished run.
  for (let i = 0; i < 50; i += 1) {
    client.poll();
  }
  assert.equal(told().length, 1, 'the goal went out again on every frame');
}

// ---- only what the player earned counts ------------------------------------
//
// The same room as above, under `earned_progress_only`: a location the room
// checked for the player is not progress, and an item of their own sitting in
// one waits until they earn it.
{
  const released = [];
  const feed = [];
  const options = { earned_progress_only: 1, goal: 0, progressive_levels: 0 };
  const { engine, client, socket, sockets } = await joinARoom({
    feed,
    options,
    onReleased: (id) => released.push(id),
  });
  const EARNED_KEY = `${GAME}_earned_0_1`;
  const SPENT_ROCKETS = `${GAME}_spent_${Consumable.ROCKET}_0_1`;
  const told = () =>
    socket.ofKind('StatusUpdate').filter((packet) => packet.status === ClientStatus.GOAL);
  assert.ok(engine.earnedOnly, 'the setting did not reach the run');
  assert.ok(
    socket.ofKind('Get').some((packet) => packet.keys.includes(EARNED_KEY)),
    'the run never asked the room what it had earned',
  );
  assert.ok(
    socket.ofKind('SetNotify').some((packet) => packet.keys.includes(EARNED_KEY)),
    'another window earning something would go unnoticed',
  );

  // The room collects the first and last levels' clears.
  const last = engine.levelCount - 1;
  socket.deliver({ cmd: 'RoomUpdate', checked_locations: [AP + 0, AP + last] });
  await settle();
  assert.equal(engine.unlocked, 1, 'a collected clear opened the ladder');
  assert.equal(engine.levelMarks(0), 0, 'a collected clear shows as taken');
  assert.ok(!engine.goalMet, 'a collected last level finished the run');
  client.poll();
  assert.equal(told().length, 0, 'the room was told of a goal nobody played');

  // Three rockets: one of ours from a collected location of ours, one of ours
  // from a location earned in an earlier visit, one found in another world.
  const ownCollected = { item: ITEM.ROCKET, location: AP + 0, player: 1, flags: 0 };
  const ownEarnedBefore = { item: ITEM.ROCKET, location: AP + 5, player: 1, flags: 0 };
  const fromElsewhere = { item: ITEM.ROCKET, location: 77, player: 2, flags: 0 };
  socket.deliver({ cmd: 'ReceivedItems', index: 0, items: [ownCollected, ownEarnedBefore, fromElsewhere] });
  socket.deliver({ cmd: 'Retrieved', keys: { [SPENT_ROCKETS]: 0, [EARNED_KEY]: [AP + 5] } });
  await settle();
  assert.equal(
    engine.consumables(Consumable.ROCKET),
    2,
    'what the room kept of earlier play, or another world\'s find, did not arrive; or a collected one did',
  );
  assert.deepEqual(released, [], 'something earned on an earlier visit was announced as news');

  // The room's message about the collected one makes no noise yet.
  const message = (item) => ({
    cmd: 'PrintJSON',
    type: 'ItemSend',
    receiving: 1,
    item,
    data: [{ text: 'found' }],
  });
  socket.deliver(message(ownCollected), message(fromElsewhere));
  await settle();
  assert.equal(feed.at(-2).withheld, true, 'a held item\'s message was not marked as held');
  assert.equal(feed.at(-1).withheld, false, 'another world\'s find was marked as held');

  // Now the player clears the first level themselves.
  engine.forceClear();
  const kinds = [];
  for (let i = 0; i < 600 && !engine.earned.includes(0); i += 1) {
    engine.update(16);
    kinds.push(...engine.drainEvents().map((event) => event.kind));
    client.poll();
  }
  assert.ok(engine.earned.includes(0), 'clearing the level did not earn its clear');
  assert.ok(kinds.includes(EventKind.EARNED), 'earning a collected clear said nothing');
  client.poll();
  assert.deepEqual(released, [ITEM.ROCKET - AP], 'the item waiting on the clear was not handed over');
  assert.equal(engine.consumables(Consumable.ROCKET), 3, 'the released rocket is not in hand');
  assert.equal(engine.unlocked, 2, 'earning the clear did not open the next level');
  assert.equal(engine.levelMarks(0) & 1, 1, 'the earned clear does not show');
  const kept = socket.ofKind('Set').filter((packet) => packet.key === EARNED_KEY);
  assert.ok(kept.length > 0, 'the room was never told what was earned');
  assert.ok(
    kept.every((packet) => packet.operations[0].operation === 'update' && Array.isArray(packet.default)),
    'earned locations were not added to a set',
  );
  assert.ok(
    kept.flatMap((packet) => packet.operations[0].value).includes(AP + 0),
    'the earned clear never reached the room',
  );

  // A new connection tells the room the whole set again, which covers anything
  // earned while the socket was down.
  await client.connect(ROOM);
  const again = await letUsIn(client, sockets, engine, {}, options);
  const resent = again
    .ofKind('Set')
    .filter((packet) => packet.key === EARNED_KEY)
    .flatMap((packet) => packet.operations[0].value);
  assert.ok(
    resent.includes(AP + 0) && resent.includes(AP + 5),
    `a new connection did not tell the room everything earned: ${resent}`,
  );

  // Another window on the slot earns the last level: the run has finished.
  again.deliver({ cmd: 'SetReply', key: EARNED_KEY, value: [AP + 0, AP + 5, AP + last] });
  await settle();
  assert.ok(engine.goalMet, 'a last level earned in another window did not finish the run');
  client.poll();
  const goal = again.ofKind('StatusUpdate').filter((packet) => packet.status === ClientStatus.GOAL);
  assert.equal(goal.length, 1, 'the earned goal was never reported');
}

// A seed from before the setting existed plays as it always did.
{
  const { engine, client, socket } = await joinARoom({
    over: { slot_data: { generator: 1, levels: [], options: { goal: 0 } } },
  });
  assert.equal(client.state, State.PLAYING, 'a seed from the first published apworld was refused');
  assert.ok(!engine.earnedOnly, 'a seed that never named the setting got it anyway');
  assert.ok(
    !socket.ofKind('Get').some((packet) => packet.keys.some((key) => key.includes('_earned_'))),
    'a run that counts every check asked what it had earned',
  );
  socket.deliver({ cmd: 'RoomUpdate', checked_locations: [AP + engine.levelCount - 1] });
  await settle();
  assert.ok(engine.goalMet, 'a collected goal on an old seed did not count');
}

// ---- a trap goes off once, however many times it is sent ------------------

{
  const { engine, socket } = await joinARoom();
  const trap = { item: ITEM.SLOW_TRAP, location: 1, player: 1, flags: 4 };
  const runItOut = () => {
    for (let i = 0; i < 4_000 && engine.slowLeftMs > 0; i += 1) {
      engine.update(16);
    }
    assert.equal(engine.slowLeftMs, 0, 'the slow never ran out, so what follows proves nothing');
  };

  // Arriving for the first time, which has to work or the rest is vacuous.
  socket.deliver({ cmd: 'ReceivedItems', index: 0, items: [trap] });
  await settle();
  engine.update(16);
  assert.ok(engine.slowLeftMs > 0, 'a trap arriving for the first time did nothing');
  runItOut();

  // The reconnection. The server resends its whole list, exactly as it does
  // with the items, and this one is a thing that happens rather than a thing
  // held: springing it again would punish a player for reloading the page.
  socket.deliver({ cmd: 'ReceivedItems', index: 0, items: [trap] });
  await settle();
  engine.update(16);
  assert.equal(
    engine.slowLeftMs,
    0,
    'a resent trap went off again, so every trap in a run would fire on reconnect',
  );

  // And the case in between: a list whose beginning is a resend and whose end
  // is news, which is what a trap sent while the socket was down looks like.
  socket.deliver({ cmd: 'ReceivedItems', index: 0, items: [trap, trap] });
  await settle();
  engine.update(16);
  assert.ok(
    engine.slowLeftMs > 0,
    'a trap sent while the connection was down was forgiven along with the old ones',
  );
}

// ---- a spend the socket was down for is not a spend that is lost ----------

{
  const key = `${GAME}_spent_${Consumable.ROCKET}_0_1`;
  const rockets = [1, 2].map((at) => ({ item: ITEM.ROCKET, location: at, player: 1, flags: 2 }));
  // Held rather than retrying on a clock, so the reconnection below is the
  // only one and happens where the test can see it.
  const { engine, client, sockets, socket } = await joinARoom({
    watching: { now: () => false, watch: () => {} },
  });

  socket.deliver({ cmd: 'ReceivedItems', index: 0, items: rockets });
  socket.deliver({ cmd: 'Retrieved', keys: { [key]: 0 } });
  await settle();
  assert.equal(engine.consumables(Consumable.ROCKET), 2, 'the rockets did not arrive');

  // The room goes away, and the player fires one anyway. Which they can: the
  // engine never stops for a connection, and a rocket that has gone off has
  // gone off whether or not anybody was told.
  socket.close();
  await settle();
  assert.equal(client.state, State.LOST);
  client.spend(Consumable.ROCKET);
  assert.equal(socket.ofKind('Set').length, 0, 'a Set went out over a socket that was closed');
  assert.equal(
    engine.consumables(Consumable.ROCKET),
    1,
    'firing one while disconnected left it on the counter',
  );

  // Back in. The spend has to go out before the question about what was
  // spent, because the server answers that with whatever the key holds when
  // the question reaches it.
  await client.connect(ROOM);
  const back = await letUsIn(client, sockets, engine);
  assert.notEqual(back, socket, 'the reconnection reused the dead socket');
  const set = back.sent.findIndex((packet) => packet.cmd === 'Set');
  const get = back.sent.findIndex((packet) => packet.cmd === 'Get');
  assert.notEqual(set, -1, 'the queued spend was never sent, so the room would hand it back');
  assert.deepEqual(back.ofKind('Set')[0].operations, [{ operation: 'add', value: 1 }]);
  assert.equal(back.ofKind('Set')[0].key, key);
  assert.ok(set < get, 'the spend went out after the question it has to answer');

  // The server now holds 1, which is what it would reply with.
  back.deliver({ cmd: 'ReceivedItems', index: 0, items: rockets });
  back.deliver({ cmd: 'Retrieved', keys: { [key]: 1 } });
  await settle();
  assert.equal(
    engine.consumables(Consumable.ROCKET),
    1,
    'the reconnection handed back a rocket that was fired while it was down',
  );
  assert.equal(back.ofKind('Set').length, 1, 'the queue was sent twice over');
  client.disconnect();
}

// ---- a tab nobody is looking at does not hammer the room ------------------

{
  let looking = false;
  let told = () => {};
  const { client, sockets, socket } = await joinARoom({
    watching: { now: () => looking, watch: (fn) => (told = fn) },
  });

  socket.close();
  await settle();
  assert.equal(client.state, State.LOST);
  assert.equal(sockets.length, 1, 'a hidden tab opened a socket nobody was waiting for');
  assert.equal(client.retrySeconds, null, 'a held retry counted down to a moment it had not set');

  // Somebody comes back. Immediately, rather than when the backoff happened
  // to be due: the whole reason for holding is that being looked at is the
  // signal.
  looking = true;
  told();
  await settle();
  assert.equal(sockets.length, 2, 'coming back to the tab did not reconnect it');
  assert.equal(client.state, State.HANDSHAKING);

  // And a visible tab still works off the clock, with something to say about
  // when it will try, because that is what the overlay reads.
  sockets.at(-1).close();
  await settle();
  assert.ok(sockets.length === 2, 'a visible tab reconnected before its own backoff');
  assert.ok(client.retrySeconds >= 0 && client.retrySeconds <= 1, `counting down to ${client.retrySeconds}s`);
  client.disconnect();
  assert.equal(client.retrySeconds, null, 'leaving the room left a retry counting down');
}

// ---- a ladder that opens by clearing comes back open ----------------------
//
// With progressive level unlock off, nothing in the item pool opens the
// ladder: clearing a level opens the next one. A solo save writes the count
// down beside its checks, but a room sends only `checked_locations`, because
// those already say it. So the whole of a returning player's progress is in
// that list, and reading it back is the only thing that reopens the ladder.
//
// The run that found this was one nobody had played: the default is
// progressive on, where the unlocks arrive as items and this path is never
// taken.
{
  // Level clears are the first few location ids, one per level, so these are
  // the first three levels cleared.
  const cleared = [0, 1, 2].map((at) => AP + at);
  const { engine } = await joinARoom({
    over: { checked_locations: cleared },
    options: { progressive_levels: 0 },
  });

  assert.equal(engine.unlocked, 4, 'a returning player came back to a closed ladder');
  assert.equal(engine.checkedCount, 3, 'the clears themselves did not come back');
}

// And the other half of the rule: under progressive unlocks the ladder is
// what the run holds, so the same list must open nothing by itself.
{
  const { engine } = await joinARoom({
    over: { checked_locations: [0, 1, 2].map((at) => AP + at) },
    options: { progressive_levels: 1 },
  });
  assert.equal(engine.unlocked, 1, 'a restored clear opened a level no item had paid for');
}

// ---- a seed from another version is refused, loudly -----------------------

{
  const engine = await loadEngine('unused', 7);
  let socket = null;
  const states = [];
  const client = new ArchipelagoClient(engine, {
    cache: new MemoryCache(),
    open: (url) => (socket = new StubSocket(url)),
    onState: (state, detail) => states.push([state, detail]),
  });
  await client.connect({ host: 'localhost', port: 38281, slot: 'twiddly' });
  socket.deliver(roomInfo());
  await settle();
  socket.deliver(
    connected(engine, {
      slot_data: { generator: engine.generator, levels: [], options: {}, ap_gems_per_level: 99 },
    }),
  );
  await settle();
  assert.equal(client.state, State.REFUSED, 'a seed the game cannot play was played anyway');
  assert.match(states.at(-1)[1], /AP gems in a level/, 'the refusal did not say why');
}

// ---- a seed from a generator this build does not know -------------------

{
  // The version gate, which comes before anything else is read out of the slot
  // data: whether any of it can be read at all is what it answers.
  const cases = [
    // A generation from the future, which is the ordinary case: a player
    // installed a newer apworld than their game.
    [{ generator: 99, levels: [], options: {}, ap_gems_per_level: 1 }, /generator 99/],
    // And one from before any of this existed, which must not be taken for
    // the oldest supported: that is exactly what the gate is for.
    [{ levels: [], options: {}, ap_gems_per_level: 1 }, /unknown generator/],
  ];
  for (const [slot_data, says] of cases) {
    const engine = await loadEngine('unused', 7);
    let socket = null;
    const states = [];
    const client = new ArchipelagoClient(engine, {
      cache: new MemoryCache(),
      open: (url) => (socket = new StubSocket(url)),
      onState: (state, detail) => states.push([state, detail]),
    });
    await client.connect({ host: 'localhost', port: 38281, slot: 'twiddly' });
    socket.deliver(roomInfo());
    await settle();
    socket.deliver(connected(engine, { slot_data }));
    await settle();
    assert.equal(client.state, State.REFUSED, `${JSON.stringify(slot_data)} was played anyway`);
    assert.match(states.at(-1)[1], says, 'the refusal did not say which generation');
    assert.equal(client.retryAt, null, 'a seed this build cannot read would be retried forever');
    // And nothing of that seed reached the run: refusing has to happen before
    // any of it is believed.
    assert.equal(engine.unlocked, 1);
  }

  // The one it does know is played.
  const { client } = await joinARoom();
  assert.equal(client.state, State.PLAYING, 'the generation this build writes was refused');
}

// ---- a refusal is not retried ---------------------------------------------

{
  const engine = await loadEngine('unused', 7);
  let socket = null;
  const client = new ArchipelagoClient(engine, {
    cache: new MemoryCache(),
    open: (url) => (socket = new StubSocket(url)),
  });
  await client.connect({ host: 'localhost', port: 38281, slot: 'twiddly' });
  socket.deliver(roomInfo());
  await settle();
  socket.deliver({ cmd: 'ConnectionRefused', errors: ['InvalidPassword'] });
  await settle();
  assert.equal(client.state, State.REFUSED);
  assert.match(client.error, /InvalidPassword/);
  assert.equal(client.retryAt, null, 'a wrong password would be retried forever');
}

console.log(
  'ap ok: handshake, datapackage cache, resync, spent items, checks sent once, ' +
    'traps spring once, spends queued while down, a hidden tab holds its retry, ' +
    'a cleared ladder comes back open, a goal the room handed over is reported, ' +
    'only earned progress counts and collected items wait for it, ' +
    'a generator 1 seed counts every check, unknown generator refused',
);
