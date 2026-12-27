import { Button, Host, Label, List, Section } from '@expo/ui/swift-ui';
import { background, buttonStyle, contentShape, foregroundStyle, frame, lineLimit, listRowBackground, listRowInsets, listRowSeparator, listStyle, padding, scrollContentBackground, shapes, tint } from '@expo/ui/swift-ui/modifiers';
import { StyleSheet, View } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { t } from '../i18n';
import { useCoreStore } from '../store/coreStore';
import { nav, routeOf, useNavStore } from '../store/navStore';
import { useTheme } from '../theme';
import type { Card, Route } from '../types/core';
import { routeKey } from '../utils/route';
import { Glass } from './controls';
import type { OwnIcon } from './Icon';
import { SYMBOLS } from './symbols';

/** Width of the column beside the pages. */
export const SIDE_BAR = 268;

export type SideBarProps = {
  tabs: { icon: OwnIcon; filled: OwnIcon; label: string }[];
  selected: number;
  onSelect: (at: number) => void;
};

const GAP = 10;
const NONE = { top: 0, leading: 0, bottom: 0, trailing: 0 };
const ALWAYS: { icon: OwnIcon; text: string; route: Route }[] = [
  { icon: 'flame', text: t('charts'), route: { type: 'Charts' } },
  { icon: 'clock', text: t('recent'), route: { type: 'Recent' } },
];

/** The system's list for the side of an iPad that lies: the tabs, and below them where one goes often. */
export function SideBar({ tabs, selected, onSelect }: SideBarProps) {
  const theme = useTheme();
  const { top, bottom } = useSafeAreaInsets();
  const libraries = useCoreStore((s) => s.libraries);
  const route = useNavStore(routeOf);
  const root = useNavStore((s) => s.stacks[s.tab].length === 0);
  const here = route && !root ? routeKey(route) : null;
  const all = Object.values(libraries ?? {});
  const liked = all.flatMap(({ liked: card }) => (card && card.trackCount > 0 ? [card] : []));
  const created: Card[] = all.flatMap((library) => library.created);

  // A page with a row of its own is marked there, every other one at its tab.
  const own = here !== null && [...ALWAYS, ...liked, ...created].some(({ route: to }) => routeKey(to) === here);

  const row = (key: string, text: string, icon: OwnIcon, on: boolean, run: () => void) => (
    <Button key={key} onPress={run} modifiers={[buttonStyle('plain'), listRowBackground('#00000000'), listRowInsets(NONE), listRowSeparator('hidden')]}>
      <Label
        title={text}
        systemImage={SYMBOLS[icon]}
        modifiers={[
          lineLimit(1),
          foregroundStyle(on ? theme.accent : theme.foreground),
          padding({ horizontal: 14, vertical: 11 }),
          frame({ maxWidth: Infinity, alignment: 'leading' }),
          background(on ? `${theme.foreground}1f` : '#00000000', shapes.capsule()),
          contentShape(shapes.rectangle()),
        ]}
      />
    </Button>
  );
  const page = (key: string, text: string, icon: OwnIcon, to: Route, card?: Card) =>
    row(key, text, icon, here === routeKey(to), () => nav.open(to, false, card));

  return (
    <View style={[styles.column, { top: top + 4, bottom: Math.max(GAP, bottom) }]}>
      <Glass shape="roundedRectangle" cornerRadius={28} />
      <Host style={styles.list} colorScheme={theme.dark ? 'dark' : 'light'} ignoreSafeArea="all">
        <List modifiers={[listStyle('sidebar'), scrollContentBackground('hidden'), tint(theme.accent)]}>
          <Section>
            {tabs.map(({ icon, filled, label }, at) => {
              const on = !own && at === selected;
              return row(label, label, on ? filled : icon, on, () => onSelect(at));
            })}
          </Section>
          <Section title={t('library')}>
            {ALWAYS.map(({ icon, text, route: to }) => page(text, text, icon, to))}
            {liked.map((card, at) => page(`liked:${at}`, card.title, 'heart_filled', card.route, card))}
          </Section>
          {created.length > 0 && (
            <Section title={t('my_playlists')}>{created.map((card, at) => page(`${at}:${card.id}`, card.title, 'list_music', card.route, card))}</Section>
          )}
        </List>
      </Host>
    </View>
  );
}

const styles = StyleSheet.create({
  column: { position: 'absolute', left: GAP, width: SIDE_BAR - GAP - 2 },
  list: { flex: 1, borderRadius: 28, overflow: 'hidden' },
});
