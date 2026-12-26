import { reloadAppAsync } from 'expo';
import { Segments, Toggle, Value } from '../../components/Primitives';
import { choose, confirm } from '../../components/Sheet';
import { t } from '../../i18n';
import { fileSize, installUpdate } from '../../native/module';
import { core, useCoreStore } from '../../store/coreStore';
import { nav } from '../../store/navStore';
import type { Update } from '../../types/core';
import { Group } from './Group';

/** Puts a downloaded update in place: at once, or by the system's installer. */
function apply({ kind, status }: Update) {
  if (status.type !== 'Ready') return;
  if (kind === 'INTERFACE') void reloadAppAsync();
  else if (!installUpdate(status.path)) nav.tell(t('update_allow'));
}

function show(update: Update) {
  const ready = update.status.type === 'Ready';
  const app = update.kind === 'APP';
  confirm({
    title: t('update_title', update.version ?? ''),
    detail: [t(app ? 'update_kind_app' : 'update_kind_interface'), !ready && t('update_size', fileSize(update.size)), update.notes]
      .filter(Boolean)
      .join('\n\n'),
    action: t(!ready ? 'update_download' : app ? 'update_install' : 'update_restart'),
    harmless: true,
    run: () => (ready ? apply(update) : core.downloadUpdate()),
  });
}

/** Says when an update is ready. Returns how to stop that. */
export const announceUpdates = () =>
  useCoreStore.subscribe(({ update }, { update: before }) => {
    if (update?.status.type !== 'Ready' || before?.status.type === 'Ready') return;
    nav.tell(t('update_told', update.version ?? ''), () => apply(update), t(update.kind === 'APP' ? 'update_install' : 'update_restart'));
  });

function label({ status }: Update): string {
  switch (status.type) {
    case 'Idle':
      return '';
    case 'Checking':
      return t('update_checking');
    case 'UpToDate':
      return t('update_none');
    case 'Available':
      return t('update_found');
    case 'Downloading':
      return t('update_loading', status.percent);
    case 'Ready':
      return t('update_ready');
    case 'Failed':
      return t('update_failed');
  }
}

export function UpdateSettings() {
  const update = useCoreStore((s) => s.update);
  if (!update) return null;
  const { type } = update.status;
  const found = type === 'Available' || type === 'Ready';
  const busy = type === 'Checking' || type === 'Downloading';
  return (
    <>
      <Group title={t('update')} />
      <Segments>
        <Value
          title={update.version ? t('update_title', update.version) : t('update_check')}
          value={label(update)}
          onPress={busy ? undefined : found ? () => show(update) : () => core.checkUpdate()}
        />
        <Toggle title={t('update_auto_check')} on={update.autoCheck} onChange={(on) => core.setAutoCheckUpdates(on)} />
        <Toggle
          title={t('update_auto_download')}
          detail={t('update_auto_download_hint')}
          on={update.autoDownload}
          onChange={(on) => core.setAutoDownloadUpdates(on)}
        />
        <Value
          title={t('update_channel')}
          value={t(update.nightly ? 'update_nightly' : 'update_stable')}
          onPress={() =>
            choose(
              t('update_channel'),
              [
                { key: false, label: t('update_stable'), detail: t('update_stable_hint') },
                { key: true, label: t('update_nightly'), detail: t('update_nightly_hint') },
              ],
              update.nightly,
              (nightly) => {
                core.setNightlyUpdates(nightly);
                core.checkUpdate();
              },
            )
          }
        />
      </Segments>
    </>
  );
}
