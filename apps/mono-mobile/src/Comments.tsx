import { FlashList } from '@shopify/flash-list';
import { memo, useState } from 'react';
import { Keyboard, Pressable, StyleSheet, Text, TextInput, View } from 'react-native';
import { call, native, useCore, type Comment } from './core';
import { dots } from './Items';
import { t } from './text';
import { useTheme } from './theme';
import { Cover, Icon, IconButton, Spinner, useKeyboard } from './widgets';

const DIM = '#ffffff99';

type Item = { heading: string } | { comment: Comment; hot: boolean };

export function Comments({ bottom }: { bottom: number }) {
  const comments = useCore('comments');
  const keyboard = useKeyboard();
  const [text, setText] = useState('');
  const { status, hot = [], latest = [], total = 0, hasMore, loadingMore } = comments ?? {};
  const items: Item[] = [
    ...(hot.length ? [{ heading: t('hot_comments') }, ...hot.map((comment) => ({ comment, hot: true }))] : []),
    { heading: t('latest_comments', total) }, ...latest.map((comment) => ({ comment, hot: false })),
  ];
  return (
    <View style={{ flex: 1, marginHorizontal: 24, paddingBottom: Math.max(bottom, keyboard) + 8 }}>
      <View style={{ flex: 1 }}>
        {status?.type !== 'Ready' ? (
          <View style={{ flex: 1, alignItems: 'center', justifyContent: 'center' }}>
            {status?.type === 'Failed' ? <Text style={{ color: DIM, fontSize: 15 }}>{status.error}</Text> : <Spinner size={28} />}
          </View>
        ) : (
          <FlashList
            data={items} keyExtractor={(item) => ('heading' in item ? item.heading : `${item.hot} ${item.comment.id}`)} getItemType={(item) => ('heading' in item ? 'heading' : 'comment')}
            keyboardShouldPersistTaps="handled" contentContainerStyle={{ paddingBottom: 16 }} maintainVisibleContentPosition={{ disabled: true }}
            onEndReachedThreshold={0.8} onEndReached={() => { if (hasMore && !loadingMore) call('loadMoreComments'); }}
            ListFooterComponent={loadingMore ? <Spinner size={22} style={{ padding: 16 }} /> : null}
            renderItem={({ item }) => ('heading' in item ? <Text style={styles.heading}>{item.heading}</Text> : <Row comment={item.comment} />)}
          />
        )}
      </View>
      <View style={styles.composer}>
        <TextInput
          multiline value={text} onChangeText={setText} placeholder={t('comment_hint')} placeholderTextColor={DIM} cursorColor="#fff"
          style={{ flex: 1, color: '#fff', fontSize: 15, minHeight: 44, maxHeight: 108, paddingVertical: 11 }}
        />
        {!!text.trim() && <IconButton name="send" label={t('send')} color="#fff" size={44} onPress={() => { call('postComment', text); setText(''); Keyboard.dismiss(); }} />}
      </View>
    </View>
  );
}

const Row = memo(function Row({ comment }: { comment: Comment }) {
  const { accent } = useTheme();
  const color = comment.liked ? accent : DIM;
  return (
    <View style={{ flexDirection: 'row', gap: 12, paddingVertical: 10 }}>
      <Cover url={comment.avatarUrl} size={34} radius={17} />
      <View style={{ flex: 1, gap: 4 }}>
        <View style={{ flexDirection: 'row', alignItems: 'center' }}>
          <View style={{ flex: 1 }}>
            <Text numberOfLines={1} style={{ color: '#ffffffcc', fontSize: 13 }}>{comment.nickname}</Text>
            <Text style={{ color: DIM, fontSize: 11 }}>{dots(native.relativeTime(comment.timeMs), comment.location)}</Text>
          </View>
          <Pressable accessibilityLabel={t('like')} onPress={() => call('toggleCommentLike', comment.id)} style={{ flexDirection: 'row', alignItems: 'center', gap: 4, padding: 8 }}>
            {comment.likedCount > 0 && <Text style={{ color, fontSize: 13 }}>{comment.likedCount}</Text>}
            <Icon name="thumbs_up" size={14} color={color} />
          </Pressable>
        </View>
        <Text style={{ color: '#fff', fontSize: 15, lineHeight: 21.5 }}>{comment.content}</Text>
        {comment.replyTo && <Text numberOfLines={4} style={styles.reply}>{comment.replyTo}</Text>}
      </View>
    </View>
  );
});

const styles = StyleSheet.create({
  heading: { color: '#fff', fontSize: 16, fontWeight: '700', paddingVertical: 10 },
  reply: { color: DIM, fontSize: 13, lineHeight: 18, borderRadius: 8, padding: 8, backgroundColor: '#ffffff14' },
  composer: { flexDirection: 'row', alignItems: 'center', borderRadius: 22, paddingLeft: 16, backgroundColor: '#ffffff1f' },
});
