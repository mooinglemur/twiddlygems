// The multiworld: everything between this game and an Archipelago server.
//
// The split here is the same one the rest of the front end keeps. The engine
// owns the rules and what the run holds; this file owns the wire and translates
// in both directions. It never touches the page: what it has to say comes out
// through the handlers it was given, so the screen can be built on top of it
// without it knowing anything about a screen.
//
// Two things about it are worth knowing before reading it.
//
// **Per-message compression is not here because it is not ours.** The protocol
// asks clients to support it and the server offers it, but in a browser the
// WebSocket implementation negotiates and inflates below the JS API. There is
// no call to make and nothing to switch on: `event.data` is the plain JSON
// either way.
//
// **Almost nothing is remembered between sessions.** What the run holds, where
// it has been and what it was set up as all come from the server every time,
// which is why a player can open the game in another browser and carry on. The
// two exceptions are the datapackage, which is a cache and is checksummed, and
// how many of the things the run can spend it has actually spent, which lives
// in the server's own data store for the same reason everything else does. See
// `reconcileSpending`.

import { Consumable } from './engine.js';

/** What the server knows this game as. Must match the apworld's own name. */
export const GAME = 'Twiddly Gems';

/**
 * The things a run can be given to spend, by the engine's own code for each.
 *
 * By code rather than by name for the same reason the solo save writes them
 * that way: the code is the identity, appending a fifth kind is safe and
 * reordering them is not. It ends up in a key in the room's data store, so it
 * is a promise in the same way a location id in a save is.
 */
const SPENDABLE = Object.values(Consumable);

/**
 * The protocol this client speaks, which is not the same as a version of this
 * game. The server refuses anything older than it supports.
 */
export const PROTOCOL_VERSION = { major: 0, minor: 6, build: 7 };

/**
 * Send us items from other worlds, from our own world, and our starting
 * inventory. All three, because the engine no longer pays out its own
 * locations under a multiworld: if the server did not send our own items back
 * we would check a location holding one of our unlocks and never get it.
 */
export const ITEMS_HANDLING = 0b111;

/** What the server is told about how the run is going. */
export const ClientStatus = { CONNECTED: 5, READY: 10, PLAYING: 20, GOAL: 30 };

/** How much the world cares about an item, as the wire spells it. */
export const ItemFlag = { PROGRESSION: 1, USEFUL: 2, TRAP: 4 };

/**
 * Where this client can be in its conversation with a server.
 *
 * `handshaking` covers everything between the socket opening and the server
 * saying we are in, which is a real state rather than a moment: the datapackage
 * may have to be fetched in the middle of it.
 */
export const State = {
  OFFLINE: 'offline',
  CONNECTING: 'connecting',
  HANDSHAKING: 'handshaking',
  PLAYING: 'playing',
  REFUSED: 'refused',
  LOST: 'lost',
};

/** How long to wait before trying again, and the ceiling it climbs to. */
const FIRST_RETRY_MS = 1_000;
const LONGEST_RETRY_MS = 30_000;

const DB_NAME = 'twiddlygems.ap';
const DB_STORE = 'datapackage';
const UUID_KEY = 'twiddlygems.ap.uuid.v1';

/**
 * One kind of thing the run can spend, as a key in the server's data store.
 *
 * Per team and slot, because a data store is shared by the whole room and two
 * players of this game in one multiworld must not share a count. Named after
 * the game rather than given a bare word, by the same convention every other
 * game follows: the store has no namespaces and a key called `spent` would be
 * a collision waiting for the second game that wanted one.
 */
function spentKey(team, slot, kind) {
  return `${GAME}_spent_${kind}_${team}_${slot}`;
}

/**
 * Where the room keeps the locations this slot earned by playing, as a list of
 * location ids, under `earned_progress_only`. Added to with `update`, which
 * the server treats as a set union on a list.
 */
function earnedKey(team, slot) {
  return `${GAME}_earned_${team}_${slot}`;
}

/**
 * What a seed means by a setting it does not name: one rolled before the
 * setting existed, played the way it was then.
 */
const BEFORE_THE_SETTING = { earned_progress_only: 0 };

/**
 * Remembers each game's half of the datapackage between visits.
 *
 * Worth caching because it is the one big thing a server sends: every item and
 * location name of every game in the room, which for a large multiworld is
 * megabytes, and it does not change. The server hands out a checksum per game
 * in `RoomInfo` before anything is asked for, so what has to be fetched is
 * exactly the games whose checksum we do not already hold.
 *
 * Backed by IndexedDB, because this is too big for localStorage and the whole
 * point is not to fetch it again. Every path falls back to keeping it in memory
 * for this visit only: a browser in private mode, or one that has had its site
 * data blocked, should cost a player a slower connect rather than the game.
 */
export class DataPackageCache {
  constructor() {
    this.memory = new Map();
    this.db = null;
  }

  /** Opens the database, or decides once and for all to do without one. */
  async ready() {
    if (this.db !== null || this.db === false) {
      return this.db;
    }
    if (typeof indexedDB === 'undefined') {
      this.db = false;
      return false;
    }
    try {
      this.db = await new Promise((resolve, reject) => {
        const request = indexedDB.open(DB_NAME, 1);
        request.onupgradeneeded = () => request.result.createObjectStore(DB_STORE);
        request.onsuccess = () => resolve(request.result);
        request.onerror = () => reject(request.error);
        request.onblocked = () => reject(new Error('the datapackage store is blocked'));
      });
    } catch (error) {
      console.warn('no datapackage cache this visit', error);
      this.db = false;
    }
    return this.db;
  }

  async read(game) {
    const db = await this.ready();
    if (!db) {
      return this.memory.get(game) ?? null;
    }
    try {
      return await new Promise((resolve, reject) => {
        const request = db.transaction(DB_STORE, 'readonly').objectStore(DB_STORE).get(game);
        request.onsuccess = () => resolve(request.result ?? null);
        request.onerror = () => reject(request.error);
      });
    } catch (error) {
      console.warn(`could not read the cached datapackage for ${game}`, error);
      return this.memory.get(game) ?? null;
    }
  }

  async write(game, entry) {
    this.memory.set(game, entry);
    const db = await this.ready();
    if (!db) {
      return;
    }
    try {
      await new Promise((resolve, reject) => {
        const store = db.transaction(DB_STORE, 'readwrite').objectStore(DB_STORE);
        const request = store.put(entry, game);
        request.onsuccess = () => resolve();
        request.onerror = () => reject(request.error);
      });
    } catch (error) {
      // A cache that cannot be written is a slower connect next time and
      // nothing worse, so this is a warning rather than a failure.
      console.warn(`could not cache the datapackage for ${game}`, error);
    }
  }
}

/** The same shape with no browser behind it, for tests and for node. */
export class MemoryCache {
  constructor() {
    this.memory = new Map();
  }

  async read(game) {
    return this.memory.get(game) ?? null;
  }

  async write(game, entry) {
    this.memory.set(game, entry);
  }
}

/** Something to identify this browser by, kept so a reconnect looks the same. */
function uuid() {
  try {
    const saved = window.localStorage.getItem(UUID_KEY);
    if (saved) {
      return saved;
    }
    const made = crypto.randomUUID();
    window.localStorage.setItem(UUID_KEY, made);
    return made;
  } catch (error) {
    // Not worth a failed connection: the server only uses this to tell one
    // client from another, and a fresh one every visit still does that.
    return `twiddlygems-${Math.random().toString(36).slice(2)}`;
  }
}

/**
 * Turns `host:port` typed by a player into the URLs worth trying.
 *
 * Secure first, because a room hosted on the official site is always secure
 * and a browser on an https page may not open a plain socket at all. A room
 * someone is running on their own machine is usually the other one, so both get
 * tried before giving up. A player who types a scheme themselves is taken at
 * their word.
 *
 * `port` is for a caller holding one separately, which the test harnesses do.
 * The page has one field and the port is typed into it.
 */
export function addressesFor(host, port) {
  const typed = String(host).trim().replace(/\/+$/, '');
  const scheme = /^(wss?):\/\//i.exec(typed);
  const bare = scheme ? typed.slice(scheme[0].length) : typed;
  // A port in the address itself wins over one passed alongside it. "host:38281"
  // is how a room gets shared and pasted, and appending the other would turn
  // that into a host on some other port, which fails in a way that reads as
  // the room being down.
  const where = /:\d+$/.test(bare) || !port ? bare : `${bare}:${port}`;
  if (scheme) {
    return [`${scheme[1].toLowerCase()}://${where}`];
  }
  return [`wss://${where}`, `ws://${where}`];
}

/** The parameters a link may carry to fill in, or join, a room. */
const LINK_KEYS = ['host', 'port', 'name', 'password', 'connect'];

/**
 * A room named by the page's own link, from its query string or its fragment.
 *
 * Both are read because both are in use: other web games' quick links use the
 * query string, and a fragment keeps a password out of every server log on
 * the way. Where both name something, the fragment wins.
 *
 * Returns `null` when the link names no room. Otherwise the room, whether to
 * join it straight away, and the query string and fragment with these keys
 * taken out, for the page to put back so a password does not stay in the
 * address bar.
 */
export function roomFromLink(search = '', hash = '') {
  const query = new URLSearchParams(search);
  const fragment = new URLSearchParams(String(hash).replace(/^#/, ''));
  const read = (key) => fragment.get(key) ?? query.get(key);
  const host = (read('host') ?? '').trim();
  const port = (read('port') ?? '').trim();
  const slot = (read('name') ?? '').trim();
  if (!host && !slot) {
    return null;
  }
  // A bare `connect` asks for it. Only an explicit no turns it off.
  const connect = read('connect');
  const strip = (params) => {
    for (const key of LINK_KEYS) {
      params.delete(key);
    }
    const left = params.toString();
    return left ? left.replace(/=(?=&|$)/g, '') : '';
  };
  return {
    host: port && !/:\d+$/.test(host) ? `${host}:${port}` : host,
    slot,
    password: read('password') ?? '',
    connect: connect !== null && !/^(0|false|no|off)$/i.test(connect.trim()),
    search: strip(query),
    hash: strip(fragment),
  };
}

/**
 * Whether anybody is looking at this tab, and how to hear about that changing.
 *
 * Reached through this rather than straight off `document` so the file keeps
 * its one rule: everything about a page comes in as a handler, which is also
 * what makes a hidden tab something a test can pretend to be.
 */
const watchingHere = {
  now: () => typeof document === 'undefined' || document.visibilityState !== 'hidden',
  watch: (told) => {
    if (typeof document !== 'undefined') {
      document.addEventListener('visibilitychange', told);
    }
  },
};

/**
 * Whether two sets of connection details name the same slot in the same room.
 *
 * The password is deliberately not part of it: getting it wrong and typing it
 * again is the same slot, and what this decides is whether the run carries
 * over or starts clean.
 */
function sameRoom(a, b) {
  if (!a || !b) {
    return false;
  }
  return a.host === b.host && String(a.port) === String(b.port) && a.slot === b.slot;
}

export class ArchipelagoClient {
  /**
   * @param engine the wasm session this connection plays into
   * @param handlers.open how to make a socket, so this can be driven in a test
   * @param handlers.cache where the datapackage lives between visits
   * @param handlers.onFeed called with a formatted message the server sent
   * @param handlers.onState called when the connection's state changes
   * @param handlers.watching whether anyone is looking at the page, and how to
   *   be told when that changes
   */
  constructor(engine, handlers = {}) {
    this.engine = engine;
    this.open = handlers.open ?? ((url) => new WebSocket(url));
    this.cache = handlers.cache ?? new DataPackageCache();
    this.onFeed = handlers.onFeed ?? (() => {});
    this.onState = handlers.onState ?? (() => {});
    /// Called with the engine's id of an item that waited on a location the
    /// player has just earned. See `releaseEarned`.
    this.onReleased = handlers.onReleased ?? (() => {});
    this.watching = handlers.watching ?? watchingHere;
    this.base = engine.apIdBase;
    this.state = State.OFFLINE;
    this.socket = null;
    this.retryAt = null;
    this.nextTryAt = null;
    this.retryIn = FIRST_RETRY_MS;
    /// Waiting for somebody to come back and look, rather than on a clock.
    /// See `retryLater`.
    this.retryHeld = false;
    this.leaveTheRoom();
    this.forget();
    this.watching.watch(() => this.looked());
  }

  /**
   * What belongs to the run rather than to one connection.
   *
   * Everything in `forget` is thrown away and asked for again on the way back
   * in. These two cannot be, because they are what this client knows and the
   * server does not: what it has spent and has not managed to say, and how
   * much of the server's list it has already acted on. A reconnection is
   * exactly when both matter.
   */
  leaveTheRoom() {
    /// Spends the server has not been told about, by kind. See `spend`.
    this.unsent = new Map();
    /// How many items off the server's list this client has applied, ever.
    /// See `onReceivedItems`.
    this.itemsApplied = 0;
  }

  /** Everything about one connection, thrown away when it ends. */
  forget() {
    this.room = null;
    this.slot = null;
    this.team = 0;
    this.players = new Map();
    this.slots = new Map();
    this.names = new Map();
    /// How many of each kind of spendable item the server has sent us, and how
    /// many the run has spent. See `reconcileSpending`.
    this.received = new Map();
    this.spent = new Map();
    this.spentKnown = false;
    /// How far into the run's own list of checks we have told the server. See
    /// `poll`.
    this.sentUpTo = 0;
    this.toldThemWeWon = false;
    this.error = null;
    /// This slot's own items from its own locations that the room checked
    /// for it, held back until the player earns the location, by the engine's
    /// location id. Only under `earned_progress_only`. See `onReceivedItems`.
    this.withheld = new Map();
    /// How far into the engine's earned list the room has been told, and how
    /// far this client has looked for something to release.
    this.earnedSentUpTo = 0;
    this.earnedSeen = 0;
  }

  // ---- the connection ----

  /**
   * Joins a room, trying each address the host resolves to in turn.
   *
   * Resolves once the socket is open and the handshake has been started, not
   * once the server has let us in: being refused is something that happens
   * later and comes out through `onState`, because a wrong password is not a
   * different kind of event from being disconnected an hour in.
   */
  async connect({ host, port, slot, password = '' }) {
    const wanted = { host, port, slot, password };
    // Before `disconnect`, which is what forgets where we were.
    const elsewhere = !sameRoom(this.room, wanted);
    this.disconnect();
    this.forget();
    if (elsewhere) {
      // A different slot's spends are not this one's to report, and its list
      // of items is not one we have applied any of.
      this.leaveTheRoom();
      this.retryIn = FIRST_RETRY_MS;
    }
    this.room = wanted;
    this.setState(State.CONNECTING);

    let lastError = null;
    for (const url of addressesFor(host, port)) {
      try {
        this.socket = await this.raise(url);
        this.listen();
        this.setState(State.HANDSHAKING);
        return;
      } catch (error) {
        lastError = error;
      }
    }
    this.error = `could not reach ${host}${port ? `:${port}` : ''}`;
    this.setState(State.OFFLINE, lastError);
    throw new Error(this.error);
  }

  /** One attempt at one address, settled by whichever comes first. */
  raise(url) {
    return new Promise((resolve, reject) => {
      let socket;
      try {
        socket = this.open(url);
      } catch (error) {
        reject(error);
        return;
      }
      const opened = () => {
        socket.removeEventListener('error', failed);
        socket.removeEventListener('close', failed);
        resolve(socket);
      };
      const failed = () => {
        socket.removeEventListener('open', opened);
        // Closing a socket that never opened is harmless and stops a slow
        // secure attempt from still being in flight while the plain one is
        // being tried.
        try {
          socket.close();
        } catch {
          // Already gone, which is the outcome being asked for.
        }
        reject(new Error(`could not open ${url}`));
      };
      socket.addEventListener('open', opened, { once: true });
      socket.addEventListener('error', failed, { once: true });
      socket.addEventListener('close', failed, { once: true });
    });
  }

  listen() {
    this.socket.addEventListener('message', (event) => {
      let packets;
      try {
        packets = JSON.parse(event.data);
      } catch (error) {
        console.warn('the server sent something that is not JSON', error);
        return;
      }
      // One frame carries any number of commands, in order.
      for (const packet of packets) {
        try {
          this.handle(packet);
        } catch (error) {
          // One bad command must not take the connection down with it: the
          // rest of the frame is very likely fine, and the alternative is a
          // player dropped out of their room by a message they never saw.
          console.error(`could not handle ${packet?.cmd}`, error);
        }
      }
    });
    this.socket.addEventListener('close', () => this.dropped());
  }

  /** Says goodbye on purpose, which is the one close that does not retry. */
  disconnect() {
    this.cancelRetry();
    const socket = this.socket;
    this.socket = null;
    if (socket) {
      socket.close();
    }
    if (this.state !== State.OFFLINE) {
      this.setState(State.OFFLINE);
    }
  }

  /**
   * The socket went away without being asked to.
   *
   * Nothing about the run is thrown away here. The engine keeps playing, and
   * what it checks while the connection is down is sent when it comes back:
   * every reconnection begins by sending the whole set, which is what that is
   * for. See `syncChecks`.
   */
  dropped() {
    if (!this.socket) {
      return;
    }
    this.socket = null;
    this.setState(State.LOST);
    this.retryLater();
  }

  /**
   * Arranges the next attempt, or waits to be looked at.
   *
   * A hidden tab is a tab nobody is reading, and a game nobody is playing
   * cannot check a location or spend anything. Retrying in the background
   * there buys nothing and costs a socket, a handshake and the whole
   * datapackage conversation every thirty seconds for as long as the tab is
   * open, so a hidden tab holds instead and goes the moment it is looked at.
   *
   * Held rather than slowed: the wait is not the point. What matters is being
   * connected when somebody is there, which `looked` covers immediately.
   *
   * Nothing about this touches what is already connected. A tab that still has
   * its socket keeps it, keeps receiving items and keeps making their noises.
   */
  retryLater() {
    const wait = Math.min(this.retryIn ?? FIRST_RETRY_MS, LONGEST_RETRY_MS);
    this.retryIn = Math.min(wait * 2, LONGEST_RETRY_MS);
    if (!this.watching.now()) {
      this.retryHeld = true;
      this.nextTryAt = null;
      return;
    }
    this.nextTryAt = Date.now() + wait;
    this.retryAt = setTimeout(() => {
      this.retryAt = null;
      this.tryAgain();
    }, wait);
  }

  /** Somebody is looking at the tab again. */
  looked() {
    if (!this.retryHeld || !this.watching.now()) {
      return;
    }
    this.retryHeld = false;
    // From the top, because the backoff was counting down to a moment nobody
    // was waiting for. Being looked at is the signal, not the clock.
    this.retryIn = FIRST_RETRY_MS;
    this.tryAgain();
  }

  tryAgain() {
    this.nextTryAt = null;
    if (this.room) {
      this.connect(this.room).catch(() => this.retryLater());
    }
  }

  /**
   * How long until the next attempt, in whole seconds, for something to say
   * so. Null when there is no attempt coming: connected, refused, or held
   * until the tab is looked at.
   */
  get retrySeconds() {
    if (this.nextTryAt === null) {
      return null;
    }
    return Math.max(0, Math.ceil((this.nextTryAt - Date.now()) / 1000));
  }

  cancelRetry() {
    if (this.retryAt !== null) {
      clearTimeout(this.retryAt);
      this.retryAt = null;
    }
    this.nextTryAt = null;
    this.retryHeld = false;
    this.room = null;
  }

  setState(state, detail = null) {
    this.state = state;
    this.onState(state, detail ?? this.error);
  }

  send(...packets) {
    if (!this.socket || this.socket.readyState !== 1) {
      return false;
    }
    this.socket.send(JSON.stringify(packets));
    return true;
  }

  // ---- the conversation ----

  handle(packet) {
    const handler = this[`on${packet.cmd}`];
    if (typeof handler === 'function') {
      handler.call(this, packet);
    }
  }

  /**
   * The server's hello, which arrives before we have said anything.
   *
   * It carries a checksum per game, so what has to be fetched is settled here
   * rather than by asking for everything and throwing most of it away.
   */
  onRoomInfo(packet) {
    this.seed = packet.seed_name;
    const checksums = packet.datapackage_checksums ?? {};
    const stale = [];
    const load = Object.keys(checksums).map(async (game) => {
      const held = await this.cache.read(game);
      if (held && held.checksum === checksums[game]) {
        this.remember(game, held);
        return;
      }
      stale.push(game);
    });

    Promise.all(load).then(() => {
      if (stale.length > 0) {
        this.awaiting = new Set(stale);
        this.send({ cmd: 'GetDataPackage', games: stale });
        return;
      }
      this.authenticate();
    });
  }

  onDataPackage(packet) {
    const games = packet.data?.games ?? {};
    for (const [game, data] of Object.entries(games)) {
      const entry = {
        checksum: data.checksum,
        items: data.item_name_to_id ?? {},
        locations: data.location_name_to_id ?? {},
      };
      this.remember(game, entry);
      this.cache.write(game, entry);
    }
    this.awaiting = null;
    this.authenticate();
  }

  /**
   * Keeps one game's names the way they get used: by id.
   *
   * The wire sends a name to id mapping, because that is what a world builds.
   * Everything a player reads goes the other way, so it is turned over once
   * here rather than searched every time a message arrives.
   */
  remember(game, entry) {
    this.names.set(game, {
      items: flip(entry.items),
      locations: flip(entry.locations),
    });
  }

  authenticate() {
    this.send({
      cmd: 'Connect',
      game: GAME,
      name: this.room.slot,
      password: this.room.password ?? '',
      uuid: uuid(),
      version: { ...PROTOCOL_VERSION, class: 'Version' },
      items_handling: ITEMS_HANDLING,
      // Deliberately none. DeathLink in the future, perhaps
      tags: [],
      slot_data: true,
    });
  }

  /**
   * Stops for good, saying why.
   *
   * For the things that will be just as wrong the next time: a seed this
   * build cannot read is not a connection problem, and retrying it every
   * second would only be a slower way of not playing. The socket goes,
   * because unlike a refused password there is nothing to correct and try
   * again over the same connection.
   */
  refuse(why) {
    this.error = why;
    this.cancelRetry();
    this.disconnect();
    this.setState(State.REFUSED);
  }

  onConnectionRefused(packet) {
    const said = (packet.errors ?? []).join(', ');
    this.error = said ? `the server refused the connection: ${said}` : 'the server refused the connection';
    // A refusal is not something to retry: the password is wrong, or the slot
    // name is, and trying the same thing every second will not fix either.
    this.cancelRetry();
    this.setState(State.REFUSED);
  }

  /**
   * We are in. This is where the run is put into the shape of this seed.
   *
   * Order matters all the way down and every step says why.
   */
  onConnected(packet) {
    this.slot = packet.slot;
    this.team = packet.team ?? 0;
    for (const player of packet.players ?? []) {
      this.players.set(`${player.team}/${player.slot}`, player.alias || player.name);
    }
    for (const [at, info] of Object.entries(packet.slot_info ?? {})) {
      this.slots.set(Number(at), info);
    }

    // Before anything is read out of the slot data, because whether any of it
    // can be read at all is what this says.
    //
    // Nothing in a seed announces its own meaning: an item id is an integer
    // whichever generation wrote it, and a setting's value is an integer
    // whichever list it was an index into. A game playing a seed built to
    // rules it does not have would not fail, it would quietly play a different
    // game. So the seed carries the number of the generator that made it and
    // this is where an unknown one stops.
    //
    // A seed with no number at all is refused for the same reason, and not
    // treated as the oldest: it was built before any of this existed, which is
    // exactly the case being guarded against.
    const generator = packet.slot_data?.generator;
    if (!Number.isInteger(generator) || !this.engine.playsGenerator(generator)) {
      const said = Number.isInteger(generator) ? `generator ${generator}` : 'an unknown generator';
      this.refuse(
        `this seed was built by ${said}, and this version of the game plays ` +
          `generator ${this.engine.generator}; one of the two needs updating`,
      );
      return;
    }

    // First, because everything after it depends on the run being the right
    // run, and because changing a setting deals the whole run again.
    const settings = packet.slot_data?.options ?? {};
    this.engine.setRemote(true);
    for (const option of this.engine.options) {
      const wanted = settings[option.key] ?? BEFORE_THE_SETTING[option.key];
      if (Number.isInteger(wanted)) {
        this.engine.setOption(option.index, wanted);
      }
    }

    // Then the one number both sides work out for themselves, held up against
    // each other. The check above says the two agree about what everything
    // means; this says they actually computed the same thing, which is a
    // different claim and can fail while that one holds. If they disagree the
    // board spawns gems for locations this seed does not have and the checks
    // behind them go nowhere, which nobody would notice until a seed would not
    // finish. So it is a bug rather than a mismatch, and it still stops here.
    const wanted = packet.slot_data?.ap_gems_per_level;
    if (Number.isInteger(wanted) && wanted !== this.engine.gemsPerLevel) {
      this.refuse(
        `this seed puts ${wanted} AP gems in a level and the game makes ` +
          `${this.engine.gemsPerLevel}, although both claim generator ${generator}`,
      );
      return;
    }

    // What the room already knows we have checked, including anything a
    // co-op partner in this same slot found. Quiet, and under a multiworld it
    // pays out nothing: it is the run's record of where it has been, which is
    // what the level picker reads.
    this.restoreChecks(packet.checked_locations ?? []);

    // Anything spent while the socket was down, before the question below
    // rather than after it. The server answers a `Get` with what the key held
    // when the question reached it, so asking first would be answered with a
    // total that predates these and hand the player back what they had
    // already fired.
    this.flushSpending();

    // How many of the things this run can spend it has already spent. The
    // server sends what it gave us, forever, and has no idea we fired any of
    // them; without this a reload hands the player back everything they spent.
    this.askWhatWasSpent();

    // We are in, so the next drop starts its backoff from the top rather than
    // from however long this one took to recover.
    this.retryIn = FIRST_RETRY_MS;

    this.setState(State.PLAYING);
    // Last: everything this run has checked, in one go. The one full send per
    // connection, which covers whatever was checked while the socket was down.
    this.syncChecks();
    this.syncEarned();
    this.send({ cmd: 'StatusUpdate', status: ClientStatus.PLAYING });
  }

  restoreChecks(ids) {
    for (const id of ids) {
      this.engine.restore(id - this.base);
    }
  }

  /**
   * The items this slot has been given.
   *
   * An index of zero means this is the whole inventory rather than an addition
   * to it, which is what every reconnection looks like. So the run forgets what
   * it was holding and is told again: everything but the unlocks stacks, and
   * adding a resent list to what was already there would double all of it.
   *
   * Nothing is written to the feed from here on purpose. What the player reads
   * is built from the server's own `PrintJSON`, which is only ever sent live,
   * so a reconnection quietly puts fifty items back rather than announcing
   * them all over again.
   *
   * Traps follow the same rule, and `itemsApplied` is what makes it possible
   * to tell a resend from news. The list's own numbering does it: an item is
   * news exactly when it sits past everything this client has already acted
   * on. So a trap sent while the socket was down still goes off on the way
   * back in, and one from an hour ago does not. A reload loses the count and
   * forgives them all, which is the right way round: a trap is an event, and
   * firing a stale one at somebody who just opened the page is the same
   * mistake as replaying an hour of item noises at them.
   */
  onReceivedItems(packet) {
    const whole = packet.index === 0;
    if (whole) {
      this.engine.forgetItems();
      this.received.clear();
      this.withheld.clear();
    }
    // Counted by watching what the engine holds rather than by reading the
    // ids, because the engine is the one that knows which numbers are
    // spendable things and it already worked it out. On the whole-list path
    // this starts from nothing, so the difference below is the total.
    const before = this.heldNow();
    const items = packet.items ?? [];
    const from = whole ? 0 : packet.index;
    const earned = this.engine.earnedOnly ? new Set(this.engine.earned) : null;
    for (let at = 0; at < items.length; at += 1) {
      const id = items[at].item - this.base;
      const waitsOn = this.waitsOn(items[at], earned);
      if (waitsOn !== null) {
        this.withheld.set(waitsOn, id);
      } else if (from + at < this.itemsApplied) {
        this.engine.receiveQuietly(id);
      } else {
        this.engine.receive(id);
      }
    }
    this.itemsApplied = Math.max(this.itemsApplied, from + items.length);
    this.countArrivals(before);
  }

  /**
   * The location an item has to wait on, or null if it is the player's now.
   *
   * Under `earned_progress_only`, an item of this slot's found in one of its
   * own locations the player has not earned can only have come from a
   * `!collect`, and is held until they do. An item found anywhere else, or
   * one the server conjured (location 0 or below), arrives as it always did.
   */
  waitsOn(item, earned) {
    if (earned === null || item.player !== this.slot || !(item.location > 0)) {
      return null;
    }
    const location = item.location - this.base;
    return earned.has(location) ? null : location;
  }

  /** Adds what the engine gained since `before` to what the room has sent. */
  countArrivals(before) {
    const after = this.heldNow();
    for (const kind of SPENDABLE) {
      const arrived = after.get(kind) - before.get(kind);
      this.received.set(kind, (this.received.get(kind) ?? 0) + arrived);
    }
    this.reconcileSpending();
  }

  /** What the run is carrying right now, by kind. */
  heldNow() {
    return new Map(SPENDABLE.map((kind) => [kind, this.engine.consumables(kind)]));
  }

  askWhatWasSpent() {
    const keys = SPENDABLE.map((kind) => spentKey(this.team, this.slot, kind));
    // And what the player earned, which is what decides what counts and what
    // is handed over.
    if (this.engine.earnedOnly) {
      keys.push(earnedKey(this.team, this.slot));
    }
    // Watched as well as asked for, so a second window on this slot spending
    // one is noticed here rather than handing the player two of it.
    this.send({ cmd: 'Get', keys }, { cmd: 'SetNotify', keys });
  }

  onRetrieved(packet) {
    for (const [key, value] of Object.entries(packet.keys ?? {})) {
      if (key === earnedKey(this.team, this.slot)) {
        this.restoreEarned(value);
        continue;
      }
      const kind = this.kindOfKey(key);
      if (kind !== null) {
        this.spent.set(kind, Number(value) || 0);
      }
    }
    this.spentKnown = true;
    this.reconcileSpending();
  }

  /** A second window on this slot spent one; keep up rather than argue. */
  onSetReply(packet) {
    if (packet.key === earnedKey(this.team, this.slot)) {
      this.restoreEarned(packet.value);
      return;
    }
    const kind = this.kindOfKey(packet.key);
    if (kind === null) {
      return;
    }
    this.spent.set(kind, Number(packet.value) || 0);
    this.reconcileSpending();
  }

  /**
   * What the room kept of the player's own play, from this window or another
   * on the same slot. Quiet: it was earned before, and what it releases was
   * news then rather than now.
   */
  restoreEarned(value) {
    if (!Array.isArray(value)) {
      return;
    }
    for (const id of value) {
      if (Number.isInteger(id)) {
        this.engine.restoreEarned(id - this.base);
      }
    }
    this.earnedSeen = this.engine.earnedCount;
    this.releaseEarned(false);
  }

  /**
   * Hands over whatever was held back on a location the player has earned.
   *
   * `live` is whether they earned it just now, which is when a trap in one
   * goes off and the page is told so it can say what arrived.
   */
  releaseEarned(live) {
    if (this.withheld.size === 0) {
      return;
    }
    const earned = new Set(this.engine.earned);
    const before = this.heldNow();
    for (const [location, item] of this.withheld) {
      if (!earned.has(location)) {
        continue;
      }
      this.withheld.delete(location);
      if (live) {
        this.engine.receive(item);
        this.onReleased(item);
      } else {
        this.engine.receiveQuietly(item);
      }
    }
    this.countArrivals(before);
  }

  /**
   * Tells the room every location the player has earned, once per connection.
   * The store adds to a set, so sending one it already has costs nothing.
   */
  syncEarned() {
    this.earnedSentUpTo = 0;
    this.sendEarned();
  }

  sendEarned() {
    if (!this.engine.earnedOnly || this.engine.earnedCount <= this.earnedSentUpTo) {
      return;
    }
    const earned = this.engine.earned;
    const went = this.send({
      cmd: 'Set',
      key: earnedKey(this.team, this.slot),
      default: [],
      want_reply: false,
      operations: [
        { operation: 'update', value: earned.slice(this.earnedSentUpTo).map((id) => id + this.base) },
      ],
    });
    // Not moved on when the socket is down, so it goes with the next send or
    // the next connection's whole list.
    if (went) {
      this.earnedSentUpTo = earned.length;
    }
  }

  kindOfKey(key) {
    for (const kind of SPENDABLE) {
      if (key === spentKey(this.team, this.slot, kind)) {
        return kind;
      }
    }
    return null;
  }

  /**
   * Works out what the run still has to spend, and tells the engine.
   *
   * The server knows what it sent and nothing about what became of it, so what
   * is left is a subtraction rather than a fact either side holds. Both halves
   * arrive on their own schedule, so this runs whenever either one lands and
   * does nothing until both have.
   *
   * It sets rather than adds, which is what `restoreConsumables` is for: this
   * is the one holding a run has that goes down.
   */
  reconcileSpending() {
    if (!this.spentKnown) {
      return;
    }
    for (const kind of SPENDABLE) {
      const sent = this.received.get(kind) ?? 0;
      const gone = (this.spent.get(kind) ?? 0) + (this.unsent.get(kind) ?? 0);
      this.engine.restoreConsumables(kind, Math.max(0, sent - gone));
    }
  }

  /**
   * The run spent one. Told to the server rather than written down here, so a
   * player picking the game up in another browser gets the run as they left
   * it.
   *
   * Queued first and sent second, because the socket may be down: a rocket
   * fired while the connection was lost has still been fired, and a `Set` that
   * quietly failed to go out would hand it back on the way in. What is queued
   * counts against the run exactly as what the server has been told does, so
   * the player sees no difference between the two.
   */
  spend(kind) {
    this.unsent.set(kind, (this.unsent.get(kind) ?? 0) + 1);
    this.flushSpending();
    // The engine has already taken it off the counter, by being the thing the
    // player fired it from. This agrees with that rather than changing it, and
    // is here so that the arithmetic has one home: what the run holds is what
    // the server sent less what this has spent, whoever happens to ask.
    this.reconcileSpending();
  }

  /**
   * Tells the server about every spend it has not heard.
   *
   * An atomic add of the whole queue rather than a new total, because two
   * windows on one slot would otherwise overwrite each other's arithmetic, and
   * because what is queued is a number of spends rather than a running count.
   *
   * Nothing leaves the queue until the send reports that it went, and one that
   * did not stops the loop: the only reason a send fails is that there is no
   * socket, so the kinds after it would fail too.
   *
   * What moves out of `unsent` moves into `spent` in the same step, so what the
   * run is holding does not flicker: the two added together are what
   * `reconcileSpending` subtracts, and this leaves that sum alone.
   */
  flushSpending() {
    if (this.slot === null) {
      return;
    }
    for (const kind of SPENDABLE) {
      const owed = this.unsent.get(kind) ?? 0;
      if (owed === 0) {
        continue;
      }
      const went = this.send({
        cmd: 'Set',
        key: spentKey(this.team, this.slot, kind),
        default: 0,
        want_reply: false,
        operations: [{ operation: 'add', value: owed }],
      });
      if (!went) {
        return;
      }
      this.unsent.set(kind, 0);
      this.spent.set(kind, (this.spent.get(kind) ?? 0) + owed);
    }
  }

  onRoomUpdate(packet) {
    if (packet.checked_locations) {
      this.restoreChecks(packet.checked_locations);
    }
    for (const player of packet.players ?? []) {
      this.players.set(`${player.team}/${player.slot}`, player.alias || player.name);
    }
  }

  /**
   * Anything the server wants shown, already assembled into parts.
   *
   * Handed on as spans rather than as a string, so the page can color an item
   * by what it is worth and a player by whether it is us. What the server sends
   * is live only: it is not replayed on a reconnection, which is exactly why
   * the feed is built from this rather than from the items themselves.
   */
  onPrintJSON(packet) {
    const parts = (packet.data ?? []).map((part) => this.readPart(part));
    this.onFeed({
      type: packet.type ?? 'Text',
      parts,
      text: parts.map((part) => part.text).join(''),
      // Whether this one is about us, which is what decides if it belongs in a
      // feed of what this run is doing or in the room's chatter.
      // `slot` is who a join, a goal, a release or a chat line is about. A
      // command's answer goes only to whoever typed it.
      ours:
        packet.type === 'CommandResult' ||
        packet.type === 'AdminCommandResult' ||
        packet.receiving === this.slot ||
        packet.item?.player === this.slot ||
        packet.slot === this.slot,
      mine: packet.receiving === this.slot,
      // In this game's own numbering, for the page to ask the engine what it
      // was. Only an item arriving carries one; a chat line or a join has no
      // item at all. The page uses it to play the sound a named filler item
      // makes, which has to come off a live message rather than off the
      // engine's own event: a reconnection replays every item the room ever
      // sent, and that would be a wall of noises nobody asked for.
      itemId: packet.item ? Number(packet.item.item) - this.base : null,
      // An item of ours the room checked for us, held until it is earned. Its
      // noise belongs to the moment it is handed over, not to this one.
      withheld:
        packet.receiving === this.slot &&
        Boolean(packet.item) &&
        this.waitsOn(packet.item, this.engine.earnedOnly ? new Set(this.engine.earned) : null) !==
          null,
    });
  }

  /** One node of a message, with every id it carries resolved to a name. */
  readPart(part) {
    const kind = part.type ?? 'text';
    if (kind === 'player_id') {
      const at = Number(part.text);
      return { kind: 'player', text: this.playerName(at), you: at === this.slot };
    }
    if (kind === 'item_id') {
      return {
        kind: 'item',
        text: this.itemName(Number(part.text), part.player),
        flags: part.flags ?? 0,
      };
    }
    if (kind === 'location_id') {
      return { kind: 'location', text: this.locationName(Number(part.text), part.player) };
    }
    if (kind === 'color') {
      return { kind: 'color', text: part.text ?? '', color: part.color ?? '' };
    }
    return { kind: 'text', text: part.text ?? '' };
  }

  playerName(at) {
    return this.players.get(`${this.team}/${at}`) ?? this.slots.get(at)?.name ?? `Player ${at}`;
  }

  /**
   * What an item is called, in the game that defines it.
   *
   * Which game that is comes off the slot it belongs to, because names and
   * numbers are only unique inside one game: two worlds in a room may both
   * have an item numbered 40 and they are not the same item.
   */
  itemName(id, player) {
    return this.nameIn(player, 'items', id) ?? `Item ${id}`;
  }

  locationName(id, player) {
    return this.nameIn(player, 'locations', id) ?? `Location ${id}`;
  }

  nameIn(player, which, id) {
    const game = this.slots.get(player)?.game;
    return game ? this.names.get(game)?.[which]?.[id] : undefined;
  }

  // ---- what the run does, on its way out ----

  /**
   * Called every frame. Sends what is new and nothing else.
   *
   * The engine's list of checks only ever grows and never repeats, so this is
   * a length compared against how far we have got, and it allocates nothing at
   * all on the overwhelming majority of frames where nothing was checked.
   *
   * That is the whole point of it. Checking a location is idempotent in the
   * engine and has to be, because it runs on every frame a board sits won, so
   * the naive version of this sends the same list thirty times a second for as
   * long as a player looks at a finished level. The server drops the
   * duplicates, and it is still rude.
   */
  poll() {
    // Before the connection check: what waited on a location the player just
    // earned is theirs whether or not anybody is listening.
    if (this.engine.earnedCount !== this.earnedSeen) {
      this.earnedSeen = this.engine.earnedCount;
      this.releaseEarned(true);
    }
    if (this.state !== State.PLAYING) {
      return;
    }
    this.sendEarned();
    if (this.engine.checkedCount > this.sentUpTo) {
      const fresh = this.engine.checked.slice(this.sentUpTo);
      this.sentUpTo = this.engine.checkedCount;
      this.send({ cmd: 'LocationChecks', locations: fresh.map((id) => id + this.base) });
    }
    if (!this.toldThemWeWon && this.engine.goalMet) {
      this.toldThemWeWon = true;
      this.send({ cmd: 'StatusUpdate', status: ClientStatus.GOAL });
    }
  }

  /**
   * Everything this run has checked, whether or not the server has heard it.
   *
   * Once per connection. A reconnection is the only time this is worth doing:
   * the socket may have been down while a level was cleared, and the server's
   * own list is the thing being caught up with. After this the count above
   * takes over and nothing is ever sent twice.
   */
  syncChecks() {
    this.sentUpTo = this.engine.checkedCount;
    const all = this.engine.checked.map((id) => id + this.base);
    if (all.length > 0) {
      this.send({ cmd: 'LocationChecks', locations: all });
    }
  }

  /** Says something in the room. */
  say(text) {
    const said = String(text).trim();
    if (said) {
      this.send({ cmd: 'Say', text: said });
    }
  }
}

/** Turns a name to id mapping into an id to name one. */
function flip(mapping) {
  const flipped = Object.create(null);
  for (const [name, id] of Object.entries(mapping)) {
    flipped[id] = name;
  }
  return flipped;
}
