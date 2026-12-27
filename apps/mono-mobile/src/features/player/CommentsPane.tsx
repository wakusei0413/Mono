import { FlashList } from '@shopify/flash-list';
import { memo, useCallback, useMemo, useState } from 'react';
import { Keyboard, StyleSheet, Text, TextInput, View } from 'react-native';
import { Cover, Icon, IconButton, Press, Spinner } from '../../components/Primitives';
import { formatUserError, t } from '../../i18n';
import { feel } from '../../native/haptics';
import { relativeTime } from '../../native/module';
import { core, useCoreStore } from '../../store/coreStore';
import { useTheme } from '../../theme';
import type { Comment } from '../../types/core';
import { dots } from '../../utils/format';

const DIM = '#ffffff99';

type Item = { heading: string; key: string } | { comment: Comment; hot: boolean; key: string };

export const CommentsPane = memo(function CommentsPane({
  bottom,
  keyboardOpen = false,
  keyboardInset = 0,
}: {
  bottom: number;
  keyboardOpen?: boolean;
  keyboardInset?: number;
}) {
  const comments = useCoreStore((s) => s.comments);
  const { status, hot = [], latest = [], total = 0, hasMore, loadingMore } = comments ?? {};

  const items = useMemo<Item[]>(
    () => [
      ...(hot.length
        ? [{ heading: t('hot_comments'), key: 'heading:hot' }, ...hot.map((comment, at) => ({ comment, hot: true, key: `hot:${at}:${comment.id}` }))]
        : []),
      { heading: t('latest_comments', total), key: 'heading:latest' },
      ...latest.map((comment, at) => ({ comment, hot: false, key: `latest:${at}:${comment.id}` })),
    ],
    [hot, latest, total],
  );

  const keyExtractor = useCallback((item: Item) => item.key, []);
  const getItemType = useCallback((item: Item) => ('heading' in item ? 'heading' : 'comment'), []);
  const onEndReached = useCallback(() => {
    if (hasMore && !loadingMore) core.loadMoreComments();
  }, [hasMore, loadingMore]);
  const listFooter = useMemo(() => (loadingMore ? <Spinner size={22} style={{ padding: 16 }} /> : null), [loadingMore]);
  const renderItem = useCallback(
    ({ item }: { item: Item }) => ('heading' in item ? <Text style={styles.heading}>{item.heading}</Text> : <CommentRow comment={item.comment} />),
    [],
  );

  // Zero double-padding on Android 8-14 adjustResize; clears keyboard on Android 15+ edge-to-edge.
  const padBottom = keyboardOpen ? keyboardInset + 8 : bottom + 8;

  return (
    <View style={{ flex: 1, marginHorizontal: 24, paddingBottom: padBottom }}>
      <View style={{ flex: 1 }}>
        {status?.type !== 'Ready' ? (
          <View style={{ flex: 1, alignItems: 'center', justifyContent: 'center' }}>
            {status?.type === 'Failed' ? <Text style={{ color: DIM, fontSize: 15 }}>{formatUserError(status.error)}</Text> : <Spinner size={28} />}
          </View>
        ) : (
          <FlashList
            data={items}
            drawDistance={600}
            keyExtractor={keyExtractor}
            getItemType={getItemType}
            keyboardShouldPersistTaps="handled"
            contentContainerStyle={styles.listContent}
            maintainVisibleContentPosition={{ disabled: true }}
            onEndReachedThreshold={0.8}
            onEndReached={onEndReached}
            ListFooterComponent={listFooter}
            renderItem={renderItem}
          />
        )}
      </View>
      <CommentComposer />
    </View>
  );
});

function CommentComposer() {
  const [text, setText] = useState('');
  const trimmed = text.trim();
  return (
    <View style={styles.composer}>
      <TextInput
        multiline
        value={text}
        onChangeText={setText}
        placeholder={t('comment_hint')}
        placeholderTextColor={DIM}
        cursorColor="#fff"
        style={{ flex: 1, color: '#fff', fontSize: 15, minHeight: 44, maxHeight: 108, paddingVertical: 11 }}
      />
      {!!trimmed && (
        <IconButton
          name="send"
          label={t('send')}
          color="#fff"
          size={44}
          onPress={() => {
            core.postComment(trimmed);
            setText('');
            Keyboard.dismiss();
          }}
        />
      )}
    </View>
  );
}

const CommentRow = memo(function CommentRow({ comment }: { comment: Comment }) {
  const accent = useTheme().accent;
  const color = comment.liked ? accent : DIM;
  return (
    <View style={{ flexDirection: 'row', gap: 12, paddingVertical: 10 }}>
      <Cover url={comment.avatarUrl} size={34} radius={17} />
      <View style={{ flex: 1, gap: 4 }}>
        <View style={{ flexDirection: 'row', alignItems: 'center' }}>
          <View style={{ flex: 1 }}>
            <Text numberOfLines={1} style={{ color: '#ffffffcc', fontSize: 13 }}>
              {comment.nickname}
            </Text>
            <Text style={{ color: DIM, fontSize: 11 }}>{dots(relativeTime(comment.timeMs), comment.location)}</Text>
          </View>
          <Press
            label={t('like')}
            onPress={() => {
              feel(comment.liked ? 'tick' : 'confirm');
              core.toggleCommentLike(comment.id);
            }}
            style={{ flexDirection: 'row', alignItems: 'center', gap: 4, padding: 8 }}
          >
            {comment.likedCount > 0 && <Text style={{ color, fontSize: 13 }}>{comment.likedCount}</Text>}
            <Icon name="thumbs_up" size={14} color={color} />
          </Press>
        </View>
        <Text style={{ color: '#fff', fontSize: 15, lineHeight: 21.5 }}>{comment.content}</Text>
        {comment.replyTo && (
          <Text numberOfLines={4} style={styles.reply}>
            {comment.replyTo}
          </Text>
        )}
      </View>
    </View>
  );
});

const styles = StyleSheet.create({
  listContent: { paddingBottom: 16 },
  heading: { color: '#fff', fontSize: 16, fontWeight: '700', paddingVertical: 10 },
  reply: { color: DIM, fontSize: 13, lineHeight: 18, borderRadius: 8, padding: 8, backgroundColor: '#ffffff14' },
  composer: { flexDirection: 'row', alignItems: 'center', borderRadius: 22, paddingLeft: 16, backgroundColor: '#ffffff1f' },
});
