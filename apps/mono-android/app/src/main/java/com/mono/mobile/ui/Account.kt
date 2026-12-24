package com.mono.mobile.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.mono.mobile.MonoPlayer
import com.mono.mobile.R

/** "Sign in", or the avatar with a small account menu. */
@Composable
fun AccountButton(mono: MonoPlayer, onSignIn: () -> Unit) {
    val user by mono.user.collectAsStateWithLifecycle()
    val expired by mono.sessionExpired.collectAsStateWithLifecycle()
    val current = user
    if (current == null || expired) {
        TextButton(onClick = onSignIn) { Text(stringResource(R.string.sign_in)) }
        return
    }
    var open by remember { mutableStateOf(false) }
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .size(48.dp)
            .clip(CircleShape)
            .clickable(onClickLabel = stringResource(R.string.account)) { open = true },
    ) {
        Cover(current.avatarUrl, 32.dp, 16.dp)
        DropdownMenu(open, onDismissRequest = { open = false }) {
            DropdownMenuItem(text = { Text(current.nickname) }, onClick = {}, enabled = false)
            DropdownMenuItem(
                text = { Text(stringResource(R.string.sign_out)) },
                onClick = {
                    open = false
                    mono.core.logout()
                },
            )
        }
    }
}
