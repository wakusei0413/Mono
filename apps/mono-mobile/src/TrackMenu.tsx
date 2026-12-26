import { useEffect, useState } from 'react';
import { Share, StyleSheet, Text, View } from 'react-native';
import { albumOf, artistsOf, call, current, HYBRID, LOCAL, native, useCore, type FileDetails, type Track } from './core';
import { CardRow } from './Items';
import { nav } from './nav';
import { decibels, format } from './Sound';
import { ask, choose, confirm, Sheet, SheetScroll, useClose } from './Sheet';
import { t } from './text';
import { useTheme } from './theme';
import { brandIcon, Cover, Fact, IconButton, MenuRow, Segments, type IconName } from './widgets';

const webUrl = ({ provider, id, likeKey }: Track) =>
  current('accounts')?.find((account) => account.provider === provider)?.trackUrl
    ?.replaceAll('{id}', id).replaceAll('{key}', likeKey.slice(provider.length + 1));

/** Everything one can do with a song. */
export const showTrackMenu = (track: Track, playlist?: string, first?: Entry[]) =>
  nav.present((closed) => <TrackMenu track={track} playlist={playlist} first={first} closed={closed} />);

type Entry = { icon: IconName; text: string; run: () => void };

function TrackMenu({ track, playlist, first, closed }: { track: Track; playlist?: string; /** Entries of the page it opens from. */ first?: Entry[]; closed: () => void }) {
  const [choosing, setChoosing] = useState(false);
  return (
    <Sheet onClosed={closed} title={choosing ? t('add_to_playlist') : undefined} onBack={() => setChoosing(false)}>
      {choosing ? <Playlists track={track} /> : <Actions track={track} playlist={playlist} first={first} onAdd={() => setChoosing(true)} />}
    </Sheet>
  );
}

function Actions({ track, playlist, first, onAdd }: { track: Track; playlist?: string; first?: Entry[]; onAdd: () => void }) {
  const theme = useTheme();
  const close = useClose();
  const liked = useCore('liked', (keys) => !!keys?.has(track.likeKey));
  const act = (run: () => void) => () => { close(); run(); };
  const album = albumOf(track);
  const online = track.provider !== LOCAL;
  return (
    <>
      <View style={styles.song}>
        <Cover url={track.coverUrl} size={48} radius={theme.controlRadius} />
        <View style={{ flex: 1 }}>
          <Text numberOfLines={1} style={{ color: theme.foreground, fontSize: 16, fontWeight: '600' }}>{track.name}</Text>
          <Text numberOfLines={1} style={{ color: theme.muted, fontSize: 13 }}>{track.artists}</Text>
        </View>
        {/* Stays open: the heart itself is the answer. */}
        <IconButton name={liked ? 'heart_filled' : 'heart'} label={t(liked ? 'unlike' : 'like')} icon={22} color={liked ? theme.heart : theme.foreground} onPress={() => call('toggleLike', track)} />
      </View>
      <SheetScroll>
        {first && <Segments>{first.map(({ icon, text, run }) => <MenuRow key={text} icon={icon} text={text} onPress={act(run)} />)}</Segments>}
        <Segments>
          <MenuRow icon="list_end" text={t('play_next')} onPress={act(() => call('playNext', track))} />
          {online && <MenuRow icon="radio" text={t('play_similar')} onPress={act(() => call('playSimilar', track))} />}
          <MenuRow icon="list_plus" text={t('add_to_playlist')} onPress={onAdd} />
        </Segments>
        <Segments>
          {artistsOf(track).map(({ id, name }) => (
            <MenuRow key={id} icon="mic_vocal" text={t('artist_named', name)} onPress={act(() => nav.open({ type: 'Artist', provider: track.provider, id }))} />
          ))}
          {album && <MenuRow icon="disc_3" text={t('album_named', track.album)} onPress={act(() => nav.open(album))} />}
          {!online && <MenuRow icon="audio_lines" text={t('properties')} onPress={act(() => showDetails(track))} />}
          {online && <MenuRow icon="share_2" text={t('share')} onPress={act(() => { Share.share({ message: [`${track.name} - ${track.artists}`, webUrl(track)].filter(Boolean).join(' ') }); })} />}
        </Segments>
        {playlist && (
          <Segments>
            <MenuRow
              icon="trash" text={t('remove_from_playlist')} color="#f2495c"
              onPress={act(() => confirm({
                title: t('remove_from_playlist'), detail: t('remove_from_playlist_detail', track.name), action: t('remove'),
                run: () => (playlist.startsWith('hybrid-') ? call('removeFromHybrid', playlist, track) : call('removeFromPlaylist', track.provider, playlist, track.id)),
              }))}
            />
          </Segments>
        )}
      </SheetScroll>
    </>
  );
}

function Playlists({ track }: { track: Track }) {
  const close = useClose();
  const created = useCore('libraries', (all) => all?.[track.provider]?.created);
  const mixed = useCore('libraries', (all) => all?.[HYBRID]?.created);
  return (
    <SheetScroll gap={0}>
      <Segments style={{ marginBottom: 6 }}>
        <MenuRow icon="plus" text={t('new_playlist')} onPress={() => { close(); newPlaylist([track.provider, HYBRID], track); }} />
      </Segments>
      {mixed?.map((card) => <CardRow key={card.id} card={card} brand={brandIcon(HYBRID)} onPress={() => { call('addToHybrid', card.id, track); close(); }} />)}
      {created?.map((card) => <CardRow key={card.id} card={card} brand={brandIcon(track.provider)} onPress={() => { call('addToPlaylist', card.id, track); close(); }} />)}
    </SheetScroll>
  );
}

const nameOf = (key: string) =>
  key === HYBRID ? t('mono_playlist') : key === LOCAL ? t('local_music') : current('accounts')?.find(({ provider }) => provider === key)?.name ?? key;

/** `places` are the platforms it can be created on, or `HYBRID`. */
export function newPlaylist(places: string[], track?: Track) {
  const name = (place: string) => ask({
    title: t('new_playlist'), label: t('playlist_name'), action: t('create'),
    run: (text) => (place === HYBRID ? call('createHybrid', text, track ?? null) : call('createPlaylist', place, text, track ?? null)),
  });
  if (places.length === 1) name(places[0]);
  else choose(t('new_playlist'), places.map((key) => ({ key, label: nameOf(key) })), undefined, name);
}

/** What is known about a file on the phone. */
const showDetails = (track: Track) => nav.present((closed) => <Details track={track} closed={closed} />);

function Details({ track, closed }: { track: Track; closed: () => void }) {
  const [file, setFile] = useState<FileDetails | null>(null);
  useEffect(() => { native.fileDetails(track.id).then(setFile); }, [track.id]);
  const gain = file?.trackGainDb ?? file?.albumGainDb;
  return file && (
    <Sheet title={track.name} onClosed={closed}>
      <SheetScroll>
        <Segments>
          <Fact title={t('file_format')} text={format(file)} />
          <Fact title={t('file_size')} text={native.fileSize(file.size)} />
          {gain != null && <Fact title={t('loudness')} text={`${decibels(gain)} dB`} />}
          <Fact title={t('file_path')} text={file.path.replace('/storage/emulated/0/', '')} />
        </Segments>
      </SheetScroll>
    </Sheet>
  );
}

const styles = StyleSheet.create({
  song: { flexDirection: 'row', alignItems: 'center', gap: 12, paddingLeft: 20, paddingRight: 8, paddingBottom: 12 },
});
