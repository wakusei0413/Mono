import { useEffect, useState } from 'react';
import { Share, StyleSheet, Text, View } from 'react-native';
import { CardRow } from '../../components/Cards';
import { brandIcon, Cover, Fact, IconButton, MenuRow, Segments, Spinner, type IconName } from '../../components/Primitives';
import { ask, choose, confirm, Sheet, SheetScroll, useClose } from '../../components/Sheet';
import { t } from '../../i18n';
import { fileSize, readFileDetails } from '../../native/module';
import { core, currentCore, useCoreStore, useLiked } from '../../store/coreStore';
import { nav } from '../../store/navStore';
import { useTheme } from '../../theme';
import { HYBRID, LOCAL, type FileDetails, type Route, type Track } from '../../types/core';
import { decibels, formatSignal, stripStoragePrefix } from '../../utils/format';
import { albumOf, artistsOf } from '../../utils/route';

const webUrl = ({ provider, id, likeKey }: Track) =>
  currentCore('accounts')
    ?.find((account) => account.provider === provider)
    ?.trackUrl?.replaceAll('{id}', id)
    .replaceAll('{key}', likeKey.slice(provider.length + 1));

export type TrackMenuEntry = { icon: IconName; text: string; run: () => void };

/** Everything one can do with a song. Uses `playlistRoute` instead of string-prefix guessing. */
export const showTrackMenu = (track: Track, playlistRoute?: Route, first?: TrackMenuEntry[]) =>
  nav.present((closed) => <TrackMenuSheet track={track} playlistRoute={playlistRoute} first={first} closed={closed} />);

function TrackMenuSheet({
  track,
  playlistRoute,
  first,
  closed,
}: {
  track: Track;
  playlistRoute?: Route;
  /** Entries of the page it opens from. */
  first?: TrackMenuEntry[];
  closed: () => void;
}) {
  const [choosing, setChoosing] = useState(false);
  return (
    <Sheet onClosed={closed} title={choosing ? t('add_to_playlist') : undefined} onBack={() => setChoosing(false)}>
      {choosing ? (
        <Playlists track={track} />
      ) : (
        <TrackActions track={track} playlistRoute={playlistRoute} first={first} onAdd={() => setChoosing(true)} />
      )}
    </Sheet>
  );
}

function TrackActions({
  track,
  playlistRoute,
  first,
  onAdd,
}: {
  track: Track;
  playlistRoute?: Route;
  first?: TrackMenuEntry[];
  onAdd: () => void;
}) {
  const theme = useTheme();
  const close = useClose();
  const liked = useLiked(track.likeKey);
  const act = (run: () => void) => () => {
    close();
    run();
  };
  const album = albumOf(track);
  const online = track.provider !== LOCAL;
  const removable = playlistRoute?.type === 'Hybrid' || playlistRoute?.type === 'Playlist';

  return (
    <>
      <View style={styles.song}>
        <Cover url={track.coverUrl} size={48} radius={theme.controlRadius} />
        <View style={{ flex: 1 }}>
          <Text numberOfLines={1} style={{ color: theme.foreground, fontSize: 16, fontWeight: '600' }}>
            {track.name}
          </Text>
          <Text numberOfLines={1} style={{ color: theme.muted, fontSize: 13 }}>
            {track.artists}
          </Text>
        </View>
        {/* Stays open: the heart itself is the answer. */}
        <IconButton
          name={liked ? 'heart_filled' : 'heart'}
          label={t(liked ? 'unlike' : 'like')}
          icon={22}
          color={liked ? theme.heart : theme.foreground}
          onPress={() => core.toggleLike(track)}
        />
      </View>
      <SheetScroll>
        {first && (
          <Segments>
            {first.map(({ icon, text, run }) => (
              <MenuRow key={text} icon={icon} text={text} onPress={act(run)} />
            ))}
          </Segments>
        )}
        <Segments>
          <MenuRow icon="list_end" text={t('play_next')} onPress={act(() => core.playNext(track))} />
          {online && <MenuRow icon="radio" text={t('play_similar')} onPress={act(() => core.playSimilar(track))} />}
          <MenuRow icon="list_plus" text={t('add_to_playlist')} onPress={onAdd} />
        </Segments>
        <Segments>
          {artistsOf(track).map(({ id, name }) => (
            <MenuRow
              key={id}
              icon="mic_vocal"
              text={t('artist_named', name)}
              onPress={act(() => nav.open({ type: 'Artist', provider: track.provider, id }))}
            />
          ))}
          {album && <MenuRow icon="disc_3" text={t('album_named', track.album)} onPress={act(() => nav.open(album))} />}
          {!online && <MenuRow icon="audio_lines" text={t('properties')} onPress={act(() => showDetails(track))} />}
          {online && (
            <MenuRow
              icon="share_2"
              text={t('share')}
              onPress={act(() => {
                void Share.share({ message: [`${track.name} - ${track.artists}`, webUrl(track)].filter(Boolean).join(' ') });
              })}
            />
          )}
        </Segments>
        {removable && (
          <Segments>
            <MenuRow
              icon="trash"
              text={t('remove_from_playlist')}
              color="#f2495c"
              onPress={act(() =>
                confirm({
                  title: t('remove_from_playlist'),
                  detail: t('remove_from_playlist_detail', track.name),
                  action: t('remove'),
                  run: () => {
                    if (playlistRoute.type === 'Hybrid') core.removeFromHybrid(playlistRoute.id, track);
                    else core.removeFromPlaylist(track.provider, playlistRoute.id, track.id);
                  },
                }),
              )}
            />
          </Segments>
        )}
      </SheetScroll>
    </>
  );
}

function Playlists({ track }: { track: Track }) {
  const close = useClose();
  const created = useCoreStore((s) => s.libraries?.[track.provider]?.created);
  const mixed = useCoreStore((s) => s.libraries?.[HYBRID]?.created);
  const account = useCoreStore((s) => s.accounts?.find((a) => a.provider === track.provider));
  const canCreateOnProvider = track.provider === LOCAL || (!!account?.user && !account.expired);
  const targets = canCreateOnProvider ? [track.provider, HYBRID] : [HYBRID];

  return (
    <SheetScroll gap={0}>
      <Segments style={{ marginBottom: 6 }}>
        <MenuRow
          icon="plus"
          text={t('new_playlist')}
          onPress={() => {
            close();
            newPlaylist(targets, track);
          }}
        />
      </Segments>
      {mixed?.map((card) => (
        <CardRow
          key={`hybrid:${card.id}`}
          card={card}
          brand={brandIcon(HYBRID)}
          onPress={() => {
            core.addToHybrid(card.id, track);
            close();
          }}
        />
      ))}
      {created?.map((card) => (
        <CardRow
          key={`${track.provider}:${card.id}`}
          card={card}
          brand={brandIcon(track.provider)}
          onPress={() => {
            core.addToPlaylist(card.id, track);
            close();
          }}
        />
      ))}
    </SheetScroll>
  );
}

const placeName = (key: string) =>
  key === HYBRID
    ? t('mono_playlist')
    : key === LOCAL
      ? t('local_music')
      : currentCore('accounts')?.find(({ provider }) => provider === key)?.name ?? key;

/** `places` are candidate platforms or `HYBRID`; filters out signed-out online platforms. */
export function newPlaylist(places: string[], track?: Track) {
  const accounts = currentCore('accounts') ?? [];
  const valid = places.filter((key) => {
    if (key === HYBRID || key === LOCAL) return true;
    const account = accounts.find((a) => a.provider === key);
    return !!account?.user && !account.expired;
  });
  const candidates = valid.length > 0 ? valid : [HYBRID];
  const promptName = (place: string) =>
    ask({
      title: t('new_playlist'),
      label: t('playlist_name'),
      action: t('create'),
      run: (text) => (place === HYBRID ? core.createHybrid(text, track ?? null) : core.createPlaylist(place, text, track ?? null)),
    });
  if (candidates.length === 1) promptName(candidates[0]);
  else choose(t('new_playlist'), candidates.map((key) => ({ key, label: placeName(key) })), undefined, promptName);
}

/** What is known about a file on the phone. */
const showDetails = (track: Track) => nav.present((closed) => <DetailsSheet track={track} closed={closed} />);

function DetailsSheet({ track, closed }: { track: Track; closed: () => void }) {
  const [file, setFile] = useState<FileDetails | null | undefined>(undefined);
  useEffect(() => {
    let active = true;
    readFileDetails(track.id)
      .then((details) => {
        if (!active) return;
        if (!details) {
          nav.tell(t('load_failed'));
          closed();
          return;
        }
        setFile(details);
      })
      .catch(() => {
        if (!active) return;
        nav.tell(t('load_failed'));
        closed();
      });
    return () => {
      active = false;
    };
  }, [track.id, closed]);

  const gain = file?.trackGainDb ?? file?.albumGainDb;
  const channels = (count: number) => t('channels', count);
  return (
    <Sheet title={track.name} onClosed={closed}>
      <SheetScroll>
        {!file ? (
          <Spinner size={28} style={{ padding: 24 }} />
        ) : (
          <Segments>
            <Fact title={t('file_format')} text={formatSignal(file, channels)} />
            <Fact title={t('file_size')} text={fileSize(file.size)} />
            {gain != null && <Fact title={t('loudness')} text={`${decibels(gain)} dB`} />}
            <Fact title={t('file_path')} text={stripStoragePrefix(file.path)} />
          </Segments>
        )}
      </SheetScroll>
    </Sheet>
  );
}

const styles = StyleSheet.create({
  song: { flexDirection: 'row', alignItems: 'center', gap: 12, paddingLeft: 20, paddingRight: 8, paddingBottom: 12 },
});
