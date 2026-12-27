import { memo, useCallback, useEffect, useMemo, useState } from 'react';
import { Keyboard, StyleSheet, View } from 'react-native';
import { Connected } from '../../components/Primitives';
import { TopBar, useCollapse } from '../../components/TopBar';
import { t } from '../../i18n';
import { core, useCoreStore, useSignInTo } from '../../store/coreStore';
import { nav, useNavStore } from '../../store/navStore';
import { useTheme } from '../../theme';
import type { SearchTab } from '../../types/core';
import { SearchResults } from './SearchResults';
import { SuggestionsList } from './SuggestionsList';

const TABS: { key: SearchTab; label: string }[] = [
  { key: 'TRACKS', label: t('songs') },
  { key: 'PLAYLISTS', label: t('playlists') },
  { key: 'ALBUMS', label: t('albums') },
  { key: 'ARTISTS', label: t('artists') },
];

/** The field is the one of the system's navigation bar; the page has the suggestions or the results. */
export const SearchScreen = memo(function SearchScreen({ bottom }: { bottom: number; front: boolean }) {
  const theme = useTheme();
  const keyword = useNavStore((s) => s.search?.keyword ?? null);
  const [query, setQuery] = useState(keyword ?? '');
  const [typing, setTyping] = useState(false);
  const search = useCoreStore((s) => s.search);
  const searchCache = useCoreStore((s) => s.searchCache);
  const signIn = useSignInTo(search?.source);
  const state = search?.keyword === keyword ? search : null;
  const [tab, setTab] = useState<SearchTab>(state?.tab ?? 'TRACKS');
  const results = useCollapse('tab');
  const suggestions = useCollapse('tab');

  const submit = useCallback((text: string) => {
    const word = text.trim();
    if (!word) return;
    Keyboard.dismiss();
    setTyping(false);
    setQuery(word);
    nav.search(word);
  }, []);
  const again = useCallback(() => {
    if (keyword) core.open({ type: 'Search', keyword });
  }, [keyword]);
  const show = useCallback((next: SearchTab) => {
    setTab(next);
    core.setSearchTab(next);
  }, []);

  const field = useMemo(
    () => ({
      value: query,
      hint: t('search_hint'),
      onOpen: () => setTyping(true),
      onChange: (text: string) => {
        setQuery(text);
        if (text === '') setTyping(true);
      },
      onClose: () => {
        setQuery('');
        setTyping(true);
      },
      onSubmit: submit,
    }),
    [query, submit],
  );

  const last = searchCache[tab];
  const held = state?.tab === tab ? state : last && last.keyword === keyword && (!state || last.source === state.source) ? last : null;
  const suggesting = keyword === null || typing;
  // The field shows what was searched for elsewhere, too.
  useEffect(() => {
    if (keyword !== null) setQuery(keyword);
  }, [keyword]);

  const tabs = useMemo(
    () => (
      <View style={styles.tabs}>
        <Connected fill choices={TABS} selected={tab} onSelect={show} />
      </View>
    ),
    [tab, show],
  );

  return (
    <View style={{ flex: 1, backgroundColor: theme.sheet }}>
      {suggesting ? (
        <SuggestionsList query={query} bottom={bottom} onPick={submit} head={0} Scroll={suggestions.Scroll} />
      ) : (
        <SearchResults state={held} shown bottom={bottom} signIn={signIn} again={again} head={0} Scroll={results.Scroll} before={tabs} />
      )}
      <TopBar large back={false} title={t('search')} search={field} />
    </View>
  );
});

const styles = StyleSheet.create({ tabs: { paddingHorizontal: 16, paddingVertical: 8, alignItems: 'center' } });
