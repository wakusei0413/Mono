import { useCallback, useEffect, useMemo, type ReactNode } from 'react';
import { StyleSheet, Text, useWindowDimensions, View } from 'react-native';
import Animated from 'react-native-reanimated';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { Actions, Logo, Segment, Segments, Spinner, Switch, TextButton } from '../../components/Primitives';
import { ask, confirm, Menu } from '../../components/Sheet';
import { barStyle, LargeTitle, TopBar, useCollapse } from '../../components/TopBar';
import { SwipeBack } from '../../components/SwipeBack';
import { useMargin } from '../../hooks/useWide';
import { pageMotion } from '../../hooks/useOwnTouch';
import { t } from '../../i18n';
import { pickPlugin } from '../../native/module';
import { Level, useBack } from '../../store/backManager';
import { core, useCoreStore } from '../../store/coreStore';
import { nav } from '../../store/navStore';
import { useTheme } from '../../theme';
import type { FoundPlugin, Plugin, PluginOffer, Plugins } from '../../types/core';
import { dots } from '../../utils/format';
import { Group } from '../settings/Group';
import { originName, showPlugin } from './PluginSheet';

const KINDS = [
  { kind: 'PROVIDER', title: t('plugins_provider') },
  { kind: 'UNKNOWN', title: t('plugins_unknown') },
] as const;

const addFile = () =>
  pickPlugin()
    .then((path) => {
      if (path) core.findPlugin(path, null);
    })
    .catch((err: Error) => nav.tell(t('plugin_unusable', err.message)));

const addAddress = () =>
  ask({
    title: t('plugin_add_address'),
    label: t('plugin_address'),
    action: t('plugin_continue'),
    initial: 'https://',
    run: (text) => {
      const address = text.trim();
      // Plain HTTP could be swapped on the way.
      if (address.startsWith('https://')) core.findPlugin(address, null);
      else nav.tell(t('plugin_https_only'));
    },
  });

const askToInstall = ({ name, version, current, source, hosts, takesOver }: FoundPlugin) =>
  confirm({
    title: t('plugin_install_title', name),
    detail: [
      `${t('plugin_version')}  ${current ? `${current} → ${version}` : version}`,
      source && `${t('plugin_source')}  ${source}`,
      `${t('plugin_servers')}\n${hosts.join('\n')}`,
      t('plugin_unreviewed'),
      takesOver && t('plugin_takes_over'),
    ]
      .filter(Boolean)
      .join('\n\n'),
    action: t('plugin_install'),
    harmless: true,
    run: () => core.installPlugin(),
  });

/** Shows what came of looking for a plugin, once. */
function useOutcome(search: Plugins['search'] | undefined) {
  useEffect(() => {
    if (!search || search.type === 'Idle' || search.type === 'Busy') return;
    if (search.type === 'Found') askToInstall(search);
    else if (search.type === 'UpToDate') nav.tell(t('plugin_up_to_date', search.version));
    else if (search.type === 'OtherPlugin') nav.tell(t('plugin_other'));
    else nav.tell(t('plugin_unusable', search.error));
    core.pluginSearchSeen();
  }, [search]);
}

/** Adding, updating, switching and deleting plugins, whatever they are for. */
export function PluginsScreen() {
  const theme = useTheme();
  const insets = useSafeAreaInsets();
  const { width } = useWindowDimensions();
  const motion = useMemo(() => pageMotion(width), [width]);
  const state = useCoreStore((s) => s.plugins);
  const { y, Scroll } = useCollapse('page');
  const margin = useMargin();
  const close = useCallback(() => nav.plugins(false), []);
  useBack(Level.Plugins, true, close);
  useOutcome(state?.search);

  const busy = state?.search.type === 'Busy';
  const all = state?.plugins ?? [];
  return (
    <Animated.View {...motion} style={StyleSheet.absoluteFill}>
      <SwipeBack onBack={close}>
        <View style={{ flex: 1, backgroundColor: theme.sheet }}>
          {!state ? (
            <View style={{ flex: 1, justifyContent: 'center', alignItems: 'center' }}>
              <Spinner />
            </View>
          ) : (
            <Scroll contentContainerStyle={{ paddingHorizontal: margin, paddingBottom: insets.bottom + 20 }}>
              <LargeTitle back />
              <Text style={{ color: theme.muted, fontSize: 14, marginHorizontal: 24 }}>{t(busy ? 'plugin_reading' : 'plugins_hint')}</Text>
              {KINDS.map(({ kind, title }) => (
                <Rows key={kind} title={title}>
                  {all
                    .filter((plugin) => plugin.kind === kind)
                    .map((plugin) => (
                      <PluginRow key={plugin.id} plugin={plugin} />
                    ))}
                </Rows>
              ))}
              <Rows title={t('plugins_available')}>
                {state.available.map((offer) => (
                  <Row key={offer.id} plugin={offer} detail={offer.version} dimmed>
                    <TextButton text={t('plugin_install')} onPress={() => core.restorePlugin(offer.id)} />
                  </Row>
                ))}
              </Rows>
            </Scroll>
          )}
          <View pointerEvents="box-none" style={barStyle}>
            <TopBar large margin={margin} y={y} title={t('plugins')} onBack={close}>
              {state && !busy && (
                <Menu
                  groups={[
                    [
                      { icon: 'folder', text: t('plugin_add_file'), run: addFile },
                      { icon: 'share_2', text: t('plugin_add_address'), run: addAddress },
                    ],
                  ]}
                >
                  {(open) => <Actions items={[{ icon: 'plus', label: t('plugin_add') }]} onPress={open} />}
                </Menu>
              )}
            </TopBar>
          </View>
        </View>
      </SwipeBack>
    </Animated.View>
  );
}

function Rows({ title, children }: { title: string; children: ReactNode[] }) {
  if (!children.length) return null;
  return (
    <>
      <Group title={title} />
      <Segments>{children}</Segments>
    </>
  );
}

function PluginRow({ plugin }: { plugin: Plugin }) {
  const { id, name, version, enabled, supported, starting, origin } = plugin;
  return (
    <Row
      plugin={plugin}
      detail={starting ? t('plugin_starting') : dots(version, originName(origin))}
      dimmed={!enabled || !supported}
      onPress={() => showPlugin(id)}
    >
      <Switch label={name} on={enabled && supported} disabled={!supported} onChange={(on) => core.setPluginEnabled(id, on)} />
    </Row>
  );
}

function Row({
  plugin,
  detail,
  dimmed,
  onPress,
  children,
}: {
  plugin: PluginOffer;
  detail: string;
  dimmed: boolean;
  onPress?: () => void;
  children: ReactNode;
}) {
  const theme = useTheme();
  return (
    <Segment onPress={onPress}>
      <View style={[styles.badge, { backgroundColor: plugin.color || theme.muted, opacity: dimmed ? 0.45 : 1 }]}>
        <Logo svg={plugin.icon} size={20} color="#fff" />
      </View>
      <View style={{ flex: 1, marginHorizontal: 14 }}>
        <Text numberOfLines={1} style={{ color: theme.foreground, fontSize: 16 }}>
          {plugin.name}
        </Text>
        <Text numberOfLines={1} style={{ color: theme.muted, fontSize: 13, marginTop: 1 }}>
          {detail}
        </Text>
      </View>
      {children}
    </Segment>
  );
}

const styles = StyleSheet.create({
  badge: { width: 38, height: 38, borderRadius: 11, alignItems: 'center', justifyContent: 'center', marginLeft: -4 },
});
