package com.mono.mobile.ui

import android.text.format.DateUtils
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.clearText
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.mono.mobile.MonoPlayer
import com.mono.mobile.R
import com.mono.mobile.core.CommentItem
import com.mono.mobile.core.LoadStatus

private val Dim = Color.White.copy(alpha = 0.6f)

@Composable
fun CommentsPane(mono: MonoPlayer, modifier: Modifier = Modifier) {
    val comments by mono.comments.collectAsStateWithLifecycle()
    Column(modifier.fillMaxSize().imePadding()) {
        Box(Modifier.weight(1f)) {
            when (val status = comments.status) {
                LoadStatus.Loading -> Centered { Spinner(28.dp) }
                is LoadStatus.Failed -> Centered { Text(status.error, color = Dim, fontSize = 15.sp) }
                LoadStatus.Ready -> {
                    val list = rememberLazyListState()
                    val nearEnd by remember {
                        derivedStateOf { (list.layoutInfo.visibleItemsInfo.lastOrNull()?.index ?: 0) >= list.layoutInfo.totalItemsCount - 6 }
                    }
                    if (comments.hasMore && !comments.loadingMore) {
                        LaunchedEffect(nearEnd, comments.latest.size) { if (nearEnd) mono.core.loadMoreComments() }
                    }
                    LazyColumn(state = list, contentPadding = PaddingValues(bottom = 16.dp), modifier = Modifier.fillMaxSize()) {
                        if (comments.hot.isNotEmpty()) {
                            item { Heading(stringResource(R.string.hot_comments)) }
                            items(comments.hot, key = { "hot ${it.id}" }) { Comment(it) { mono.core.toggleCommentLike(it.id) } }
                        }
                        item { Heading(stringResource(R.string.latest_comments, comments.total.toLong())) }
                        items(comments.latest, key = { it.id }) { Comment(it) { mono.core.toggleCommentLike(it.id) } }
                        if (comments.loadingMore) item { Box(Modifier.fillMaxWidth().padding(16.dp), Alignment.Center) { Spinner(22.dp) } }
                    }
                }
            }
        }
        Composer(mono)
    }
}

@Composable
private fun Composer(mono: MonoPlayer) {
    val text = rememberTextFieldState()
    val focus = LocalFocusManager.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(22.dp))
            .background(Color.White.copy(alpha = 0.12f))
            .padding(start = 16.dp),
    ) {
        BasicTextField(
            state = text,
            lineLimits = TextFieldLineLimits.MultiLine(maxHeightInLines = 4),
            textStyle = TextStyle(color = Color.White, fontSize = 15.sp),
            cursorBrush = SolidColor(Color.White),
            modifier = Modifier.weight(1f).heightIn(min = 44.dp).padding(vertical = 12.dp),
            decorator = { field ->
                if (text.text.isEmpty()) Text(stringResource(R.string.comment_hint), color = Dim, fontSize = 15.sp)
                field()
            },
        )
        if (text.text.isNotBlank()) {
            IconButton(R.drawable.ic_send, stringResource(R.string.send), {
                mono.core.postComment(text.text.toString())
                text.clearText()
                focus.clearFocus()
            }, size = 44.dp, iconSize = 20.dp, tint = Color.White)
        }
    }
}

@Composable
private fun Heading(text: String) = Text(
    text, color = Color.White, fontSize = 16.sp, fontWeight = FontWeight.Bold, modifier = Modifier.padding(vertical = 10.dp),
)

@Composable
private fun Comment(comment: CommentItem, onLike: () -> Unit) {
    Row(Modifier.fillMaxWidth().padding(vertical = 10.dp), Arrangement.spacedBy(12.dp)) {
        Cover(comment.avatarUrl, 34.dp, 17.dp)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text(comment.nickname, color = Color.White.copy(alpha = 0.8f), fontSize = 13.sp, maxLines = 1)
                    val time = remember(comment.timeMs) {
                        DateUtils.getRelativeTimeSpanString(comment.timeMs.toLong(), System.currentTimeMillis(), DateUtils.MINUTE_IN_MILLIS).toString()
                    }
                    Text(listOfNotNull(time, comment.location).joinToString(" · "), color = Dim, fontSize = 11.sp)
                }
                val color = if (comment.liked) LocalTokens.current.accent else Dim
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                    modifier = Modifier.clip(CircleShape).clickable(onClickLabel = stringResource(R.string.like), onClick = onLike).padding(8.dp),
                ) {
                    if (comment.likedCount > 0u) Text("${comment.likedCount}", color = color, fontSize = 13.sp)
                    Icon(painterResource(R.drawable.ic_thumbs_up), null, Modifier.size(14.dp), color)
                }
            }
            Text(comment.content, color = Color.White, fontSize = 15.sp, lineHeight = 21.5.sp)
            comment.replyTo?.let {
                Text(
                    it, color = Dim, fontSize = 13.sp, lineHeight = 18.sp, maxLines = 4,
                    modifier = Modifier.clip(RoundedCornerShape(8.dp)).background(Color.White.copy(alpha = 0.08f)).padding(8.dp),
                )
            }
        }
    }
}
