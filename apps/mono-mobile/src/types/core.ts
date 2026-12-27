/** Tracks whether a song is already queued or played. Shared across UI & store. */
export const LOCAL = 'local';
/** Stands for the playlists of Mono itself. */
export const HYBRID = 'mono';

/** The records of `crates/mono-ffi`; enums arrive as their names. */
export type LyricLine = {
  startMs: number;
  text: string;
  translation: string | null;
  romaji: string | null;
  background: string | null;
  /** The second voice of a duet. */
  alignEnd: boolean;
};

export type Track = {
  provider: string;
  id: string;
  name: string;
  alias: string | null;
  artists: string;
  artistList: { id: string; name: string }[];
  album: string;
  albumId: string;
  coverUrl: string | null;
  durationMs: number;
  vip: boolean;
  likeKey: string;
};

export type Route =
  | { type: 'Home' | 'Recent' | 'Charts' | 'Library' }
  | { type: 'Daily' | 'Radio' | 'Liked'; provider: string }
  | { type: 'Playlist' | 'Album' | 'Artist' | 'Chart'; provider: string; id: string }
  /** A playlist of Mono itself, with songs of any platform. */
  | { type: 'Hybrid'; id: string }
  | { type: 'Search'; keyword: string };

export type Status =
  | { type: 'Loading' }
  | { type: 'Ready' }
  | { type: 'Failed'; error: string; verifyUrl: string | null };

export type Card = {
  route: Route;
  id: string;
  title: string;
  subtitle: string;
  coverUrl: string | null;
  trackCount: number;
  playCount: string | null;
};

export type Quality = 'STANDARD' | 'HIGHER' | 'LOSSLESS' | 'HI_RES';

export type RepeatMode = 'ALL' | 'ONE' | 'SHUFFLE';

export type Player = {
  track: Track | null;
  state: 'IDLE' | 'LOADING' | 'PLAYING' | 'PAUSED' | 'ENDED' | 'FAILED';
  positionMs: number;
  startsInMs: number;
  durationMs: number;
  speed: number;
  /** When `positionMs` was true, on the clock of `Date.now()`. */
  at: number;
  repeatMode: RepeatMode;
  quality: Quality | null;
  substitute: string | null;
  likeCount: string | null;
};

export type Trend =
  | { type: 'Up' | 'Down'; by: number }
  | { type: 'Same' | 'New' }
  | { type: 'Surge'; percent: number };

/** What a page knows about the song at `index`. */
export type Note = {
  index: number;
  /** Percent heard. */
  progress: number | null;
  trend: Trend | null;
};

export type Page = {
  route: Route;
  status: Status;
  title: string;
  subtitle: string;
  coverUrl: string | null;
  tracks: Track[];
  collected: boolean | null;
  owned: boolean;
  /** Can be renamed and deleted. */
  editable: boolean;
  notes: Note[];
  albums: Card[];
  loadingMore: boolean;
  canLoadMore: boolean;
};

export type Library = {
  provider: string;
  liked: Card | null;
  created: Card[];
  collected: Card[];
  albums: Card[];
  artists: Card[];
};

export type SearchTab = 'TRACKS' | 'PLAYLISTS' | 'ALBUMS' | 'ARTISTS';

export type SearchSection = {
  provider: string;
  name: string;
  status: Status;
  tracks: Track[];
  cards: Card[];
  loadingMore: boolean;
  canLoadMore: boolean;
};

export type Comment = {
  id: string;
  nickname: string;
  avatarUrl: string | null;
  content: string;
  timeMs: number;
  likedCount: number;
  liked: boolean;
  location: string | null;
  replyTo: string | null;
};

export type AccountProfile = {
  id: string;
  nickname: string;
  avatarUrl: string | null;
  active: boolean;
};

export type Account = {
  provider: string;
  name: string;
  user: { nickname: string; avatarUrl: string | null } | null;
  profiles: AccountProfile[];
  expired: boolean;
  hasDaily: boolean;
  hasRadio: boolean;
  hasSavedAlbums: boolean;
  /** The logo as SVG text. */
  icon: string;
  /** A song's web page, with `{id}` and `{key}` (the like key) to fill in. */
  trackUrl: string | null;
};

export type Loudness = 'OFF' | 'TRACK' | 'ALBUM';

export type Exclusive =
  | { type: 'Off' | 'Opening' | 'NoDac' | 'OldSystem' | 'Unsupported' }
  | { type: 'Active'; sampleRate: number; bits: number; bitPerfect: boolean };

/** The way of the current song from its file to the output. */
export type Signal = {
  format: string | null;
  sampleRate: number | null;
  bits: number | null;
  bitrateKbps: number | null;
  channels: number | null;
  outputRate: number | null;
  outputFormat: string | null;
  resampled: boolean;
  bitPerfect: boolean;
  gainDb: number | null;
  /** The file that plays instead of the online song. */
  takeover: string | null;
};

export type FileDetails = {
  path: string;
  format: string;
  sampleRate: number | null;
  bits: number | null;
  channels: number | null;
  bitrateKbps: number | null;
  size: number;
  trackGainDb: number | null;
  albumGainDb: number | null;
};

export type LanguageKey = 'auto' | 'zh-CN' | 'en';

export type EqBand = { freqHz: number; gainDb: number };

export type Sound = {
  speed: number;
  crossfadeMs: number;
  loudness: Loudness;
  eqOn: boolean;
  eqPreset: string | null;
  eqPreampDb: number;
  eqBands: EqBand[];
  exclusive: Exclusive;
  eqPerDevice: boolean;
  /** What plays the music now. */
  device: string | null;
  signal: Signal;
};

export type Settings = {
  quality: Quality;
  trackQualities: Quality[];
  autoplay: boolean;
  /** Not told by an app older than these. */
  motion?: boolean;
  visualEffects?: boolean;
  showTranslation: boolean;
  showRomaji: boolean;
  sleepMinutes: number | null;
  sleepAfterTrack: boolean;
  cacheLimitMb: number;
  preferLocal: boolean;
  sound: Sound;
};

export type Palette = {
  dark: boolean;
  heart: string;
  accent: string;
  onAccent: string;
  chosen: string;
  onChosen: string;
  indicator: string;
  onIndicator: string;
  canvas: string;
  elevated: string;
  surface: string;
  border: string;
  foreground: string;
  muted: string;
  controlRadius: number;
  coverRadius: number;
};

export type Appearance = 'System' | 'Light' | 'Dark';

export type Look = {
  appearance: Appearance;
  wallpaper: boolean;
  wallpaperSupported: boolean;
  light: Palette;
  dark: Palette;
};

export type HomeItem = { provider: string; card: Card | null; track: Track | null };
export type HomeDaily = { provider: string; tracks: Track[] };
export type HomeFailure = { provider: string; status: Status };

export type SearchState = {
  source: string | null;
  keyword: string;
  tab: SearchTab;
  sections: SearchSection[];
};

export type CoreStates = {
  player: Player;
  queue: { tracks: Track[]; index: number };
  /** The `likeKey` of every liked song. */
  liked: Set<string>;
  /** An endless feed mixing every platform's recommendations. */
  home: {
    platforms: string[];
    loading: boolean;
    daily: HomeDaily[];
    items: HomeItem[];
    loadingMore: boolean;
    canLoadMore: boolean;
    failed: HomeFailure[];
  };
  libraries: Record<string, Library>;
  /** By canonical `routeKey`. */
  pages: Map<string, Page>;
  charts: { provider: string; platforms: string[]; status: Status; charts: Card[] };
  /** Titled parts of the current song. */
  chapters: { startMs: number; title: string }[];
  search: SearchState | null;
  suggestions: { keyword: string; items: string[] };
  comments: { status: Status; total: number; hot: Comment[]; latest: Comment[]; hasMore: boolean; loadingMore: boolean };
  accounts: Account[];
  /** The platform that goes first where one has to. */
  source: string | null;
  local: { all: Route; folders: string[]; trackCount: number; scanning: boolean } | null;
  settings: Settings | null;
  lyricOffset: number;
  /** Only on iOS, whose lyrics React Native draws for now. */
  lyrics: LyricLine[];
  /** Null while they load. */
  hasLyrics: boolean | null;
  look: Look;
  /** Null in an app that doesn't update itself, like Mono Dev. */
  update: Update | null;
  plugins: Plugins | null;
};

/** A plugin that comes with the app and isn't installed. */
export type PluginOffer = {
  id: string;
  name: string;
  description: string;
  version: string;
  /** The logo as SVG text. */
  icon: string;
  color: string;
};

export type Plugin = PluginOffer & {
  /** What it is for. */
  kind: 'PROVIDER' | 'UNKNOWN';
  origin: 'PREINSTALLED' | 'INSTALLED' | 'DEVELOPMENT';
  enabled: boolean;
  /** Whether this Mono can run it. */
  supported: boolean;
  starting: boolean;
  removable: boolean;
  /** The only servers it can reach. */
  hosts: string[];
  /** The address it was installed from, and is updated from. */
  source: string | null;
  /** Version of the preinstalled plugin that it replaced. */
  replaces: string | null;
};

export type FoundPlugin = {
  type: 'Found';
  name: string;
  version: string;
  /** Version of the plugin it would replace. */
  current: string | null;
  source: string | null;
  hosts: string[];
  /** It could use an account that is signed in. */
  takesOver: boolean;
};

export type Plugins = {
  plugins: Plugin[];
  available: PluginOffer[];
  /** What came of `findPlugin`. */
  search:
    | { type: 'Idle' }
    | { type: 'Busy' }
    | { type: 'OtherPlugin' }
    | { type: 'UpToDate'; version: string }
    | { type: 'Failed'; error: string }
    | FoundPlugin;
};

export type Update = {
  /** Every night's version instead of the stable ones. */
  nightly: boolean;
  autoCheck: boolean;
  autoDownload: boolean;
  status:
    | { type: 'Idle' | 'Checking' | 'UpToDate' | 'Available' | 'Failed' }
    | { type: 'Downloading'; percent: number }
    | { type: 'Ready'; path: string };
  version: string | null;
  /** The interface alone starts by itself; the whole app is up to the system's installer. */
  kind: 'INTERFACE' | 'APP' | null;
  notes: string;
  size: number;
};
