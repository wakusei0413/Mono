import { useEffect, useState } from 'react';
import { Linking, PermissionsAndroid, Platform, Text } from 'react-native';
import { MenuRow, Segments, Spinner, Toggle } from '../../components/Primitives';
import { Sheet, SheetScroll } from '../../components/Sheet';
import { t } from '../../i18n';
import { readMusicFolders } from '../../native/module';
import { core, currentCore, useCoreStore } from '../../store/coreStore';
import { nav } from '../../store/navStore';
import { useTheme } from '../../theme';
import { stripStoragePrefix } from '../../utils/format';

/** Asks for the music on the phone if needed. The first time every folder with music joins the library. */
export async function chooseFolders() {
  if (Platform.OS === 'android') {
    const { READ_MEDIA_AUDIO, READ_EXTERNAL_STORAGE } = PermissionsAndroid.PERMISSIONS;
    const answer = await PermissionsAndroid.request(Number(Platform.Version) >= 33 ? READ_MEDIA_AUDIO : READ_EXTERNAL_STORAGE);
    // Refused for good: only the system's page can change that.
    if (answer === PermissionsAndroid.RESULTS.NEVER_ASK_AGAIN) return void Linking.openSettings();
    if (answer !== PermissionsAndroid.RESULTS.GRANTED) return;
  }
  if (!currentCore('local')?.folders.length) {
    try {
      const found = await readMusicFolders();
      if (found.length) core.setLocalFolders(found.map(({ path }) => path));
    } catch (err) {
      console.warn('readMusicFolders failed', err);
      nav.tell(t('load_failed'));
      return;
    }
  }
  nav.present((closed) => <FoldersSheet closed={closed} />);
}

/** Which folders of the phone belong to the library. */
function FoldersSheet({ closed }: { closed: () => void }) {
  const theme = useTheme();
  const local = useCoreStore((s) => s.local);
  const chosen = local?.folders ?? [];
  const [found, setFound] = useState<{ path: string; songs: number }[] | null>(null);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    let active = true;
    readMusicFolders()
      .then((items) => {
        if (active) setFound(items);
      })
      .catch((err) => {
        console.warn('readMusicFolders failed', err);
        if (active) {
          setFailed(true);
          setFound([]);
        }
      });
    return () => {
      active = false;
    };
  }, []);

  const gone = chosen
    .filter((path) => !found?.some((folder) => folder.path === path))
    .map((path) => ({ path, songs: 0 }));
  const folders = found && [...found, ...gone];

  return (
    <Sheet title={t('music_folders')} onClosed={closed}>
      <SheetScroll>
        {!folders ? (
          <Spinner size={28} style={{ padding: 24 }} />
        ) : failed ? (
          <Text style={{ color: theme.muted, fontSize: 14, paddingHorizontal: 24, paddingVertical: 8 }}>{t('load_failed')}</Text>
        ) : !folders.length ? (
          <Text style={{ color: theme.muted, fontSize: 14, paddingHorizontal: 24, paddingVertical: 8 }}>{t('no_music_found')}</Text>
        ) : (
          <Segments>
            {folders.map(({ path, songs }) => (
              <Toggle
                key={path}
                title={path.split('/').at(-1) ?? path}
                detail={t('folder_detail', songs, stripStoragePrefix(path, true))}
                on={chosen.includes(path)}
                onChange={(on) => core.setLocalFolders(on ? [...chosen, path] : chosen.filter((other) => other !== path))}
              />
            ))}
          </Segments>
        )}
        {chosen.length > 0 && (
          <>
            <Segments>
              <MenuRow icon="refresh_cw" text={t(local?.scanning ? 'local_scanning' : 'local_rescan')} onPress={() => core.rescanLocal()} />
              <MenuRow icon="audio_lines" text={t('scan_loudness')} onPress={() => core.scanLoudness()} />
            </Segments>
            <Text style={{ color: theme.muted, fontSize: 13, marginHorizontal: 24 }}>{t('scan_loudness_hint')}</Text>
          </>
        )}
      </SheetScroll>
    </Sheet>
  );
}
