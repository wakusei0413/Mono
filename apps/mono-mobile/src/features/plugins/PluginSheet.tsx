import { useEffect } from 'react';
import { Fact, MenuRow, Segments } from '../../components/Primitives';
import { choose, Sheet, SheetScroll, useClose } from '../../components/Sheet';
import { t } from '../../i18n';
import { core, useCoreStore } from '../../store/coreStore';
import { nav } from '../../store/navStore';
import type { Plugin } from '../../types/core';
import { dots } from '../../utils/format';

export function originName(origin: Plugin['origin']): string | undefined {
  switch (origin) {
    case 'INSTALLED':
      return t('plugin_installed');
    case 'DEVELOPMENT':
      return t('plugin_development');
    case 'PREINSTALLED':
      return undefined;
  }
}

export const showPlugin = (id: string) => nav.present((closed) => <PluginSheet id={id} closed={closed} />);

/** What a plugin may do and what can be done with it. Closes once the plugin is gone. */
function PluginSheet({ id, closed }: { id: string; closed: () => void }) {
  const plugin = useCoreStore((s) => s.plugins?.plugins.find((p) => p.id === id));
  useEffect(() => {
    if (!plugin) closed();
  }, [plugin, closed]);
  if (!plugin) return null;
  return (
    <Sheet title={plugin.name} onClosed={closed}>
      <Details plugin={plugin} />
    </Sheet>
  );
}

function Details({ plugin }: { plugin: Plugin }) {
  const { id, name, description, version, origin, hosts, source, replaces, removable } = plugin;
  const close = useClose();
  const then = (run: () => void) => () => {
    close();
    run();
  };
  const remove = () =>
    choose(
      t('plugin_remove_title', name),
      [
        { key: false, label: t('plugin_remove_only'), detail: t('plugin_remove_only_hint') },
        { key: true, label: t('plugin_remove_data'), detail: t('plugin_remove_data_hint') },
      ],
      undefined,
      (withData) => core.removePlugin(id, withData),
    );
  return (
    <SheetScroll>
      <Segments>
        <Fact title={dots(version, originName(origin))} text={description} />
        <Fact title={t('plugin_servers')} text={hosts.join('\n')} />
        {source && <Fact title={t('plugin_source')} text={source} />}
      </Segments>
      {removable && (
        <Segments>
          {source && <MenuRow icon="refresh_cw" text={t('plugin_update')} onPress={then(() => core.findPlugin(source, id))} />}
          {replaces && <MenuRow icon="previous" text={t('plugin_restore', replaces)} onPress={then(() => core.restorePlugin(id))} />}
          <MenuRow icon="trash" text={t('plugin_remove')} color="#f2495c" onPress={then(remove)} />
        </Segments>
      )}
    </SheetScroll>
  );
}
