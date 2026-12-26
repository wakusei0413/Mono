package com.mono.mobile.rn

import android.content.Context
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.DropdownMenuGroup
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.DropdownMenuPopup
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.MenuDefaults
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SegmentedListItem
import androidx.compose.material3.ShortNavigationBar
import androidx.compose.material3.ShortNavigationBarItem
import androidx.compose.material3.Snackbar
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import com.mono.mobile.ui.LocalTokens
import com.mono.mobile.ui.SvgIcon
import expo.modules.kotlin.AppContext
import expo.modules.kotlin.records.Field
import expo.modules.kotlin.records.Record
import expo.modules.kotlin.viewevent.EventDispatcher
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

class TabRecord : Record {
    @Field val label: String = ""
    @Field val icon: String = ""
    @Field val filled: String = ""
}

/** Icons only; the current one is filled. */
class NavBarView(context: Context, appContext: AppContext) : ControlView(context, appContext) {
    var tabs by mutableStateOf(emptyList<TabRecord>())
    var selected by mutableIntStateOf(0)
    private val onTab by EventDispatcher<Map<String, Int>>()

    @Composable
    override fun Control() = Box(Modifier.fillMaxSize(), Alignment.Center) {
        // Never told to fill: a least width would go on to every item, and each would be as wide as the bar.
        ShortNavigationBar(containerColor = Color.Transparent, windowInsets = WindowInsets(0)) {
            tabs.forEachIndexed { at, tab ->
                ShortNavigationBarItem(
                    selected = at == selected,
                    onClick = { onTab(mapOf("at" to at)) },
                    icon = { SvgIcon(if (at == selected) tab.filled else tab.icon, 24.dp, tab.label) },
                    label = null,
                )
            }
        }
    }
}

class SnackbarView(context: Context, appContext: AppContext) : ControlView(context, appContext) {
    var text by mutableStateOf("")
    var action by mutableStateOf<String?>(null)
    private val onAction by EventDispatcher<Unit>()

    @Composable
    override fun Control() = Box(Modifier.fillMaxSize(), Alignment.BottomCenter) {
        // It fills the width by itself; asked to, it would stretch the button as well.
        Snackbar(
            action = action?.let { { TextButton({ onAction(Unit) }, colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.inversePrimary)) { Text(it) } } },
        ) { Text(text) }
    }
}

/** Asks before what cannot be taken back or, with a [label], for a text. It has a window of its own. */
class DialogView(context: Context, appContext: AppContext) : ControlView(context, appContext) {
    var title by mutableStateOf("")
    var detail by mutableStateOf<String?>(null)
    var label by mutableStateOf<String?>(null)
    var initial by mutableStateOf("")
    var lines by mutableIntStateOf(1)
    var action by mutableStateOf("")
    var cancel by mutableStateOf("")
    var harmless by mutableStateOf(false)

    /** Null for no. */
    private val onAnswer by EventDispatcher<Map<String, String?>>()
    private var answered = false

    private fun answer(text: String?) {
        if (answered) return
        answered = true
        onAnswer(mapOf("text" to text))
    }

    @Composable
    override fun Control() {
        val asked = label
        var field by remember(initial) { mutableStateOf(TextFieldValue(initial, TextRange(initial.length))) }
        val text = field.text.trim()
        AlertDialog(
            onDismissRequest = { answer(null) },
            title = { Text(title) },
            text = {
                if (asked == null) return@AlertDialog Text(detail.orEmpty(), Modifier.verticalScroll(rememberScrollState()))
                val focus = remember { FocusRequester() }
                OutlinedTextField(
                    field, { field = it }, Modifier.fillMaxWidth().focusRequester(focus),
                    label = { Text(asked) }, singleLine = lines == 1, minLines = lines, maxLines = lines,
                )
                LaunchedEffect(Unit) { focus.requestFocus() }
            },
            confirmButton = {
                val colors = if (asked == null && !harmless) ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error) else ButtonDefaults.textButtonColors()
                TextButton({ answer(text) }, enabled = asked == null || text.isNotEmpty(), colors = colors) { Text(action) }
            },
            dismissButton = { TextButton({ answer(null) }) { Text(cancel) } },
        )
    }
}

class OptionRecord : Record {
    @Field val label: String = ""
    @Field val detail: String? = null
}

/** One of several, in Material's bottom sheet. It has a window of its own. */
class OptionsView(context: Context, appContext: AppContext) : ControlView(context, appContext) {
    var title by mutableStateOf("")
    var options by mutableStateOf(emptyList<OptionRecord>())
    var selected by mutableIntStateOf(-1)
    var check by mutableStateOf("")
    private val onPick by EventDispatcher<Map<String, Int>>()
    private val onClosed by EventDispatcher<Unit>()

    @OptIn(ExperimentalMaterial3Api::class)
    @Composable
    override fun Control() {
        val sheet = rememberModalBottomSheetState(skipPartiallyExpanded = true)
        val scope = rememberCoroutineScope()
        var picked by remember { mutableStateOf(false) }
        var closed by remember { mutableStateOf(false) }
        fun finish() {
            if (closed) return
            closed = true
            onClosed(Unit)
        }
        ModalBottomSheet(onDismissRequest = ::finish, sheetState = sheet) {
            Text(title, Modifier.padding(start = 24.dp, end = 24.dp, bottom = 12.dp), style = MaterialTheme.typography.titleLarge)
            Column(
                Modifier.verticalScroll(rememberScrollState()).padding(horizontal = 16.dp),
                verticalArrangement = Arrangement.spacedBy(ListItemDefaults.SegmentedGap),
            ) {
                options.forEachIndexed { at, option ->
                    SegmentedListItem(
                        selected = at == selected,
                        onClick = {
                            if (picked) return@SegmentedListItem
                            picked = true
                            onPick(mapOf("at" to at))
                            scope.launch { sheet.hide() }.invokeOnCompletion { finish() }
                        },
                        shapes = ListItemDefaults.segmentedShapes(at, options.size),
                        supportingContent = option.detail?.let { { Text(it) } },
                        trailingContent = if (at == selected) ({ SvgIcon(check, 20.dp) }) else null,
                    ) { Text(option.label) }
                }
                Spacer(Modifier.height(16.dp))
            }
        }
    }
}

class MenuItemRecord : Record {
    @Field val icon: String = ""
    @Field val text: String = ""
    @Field val destructive: Boolean = false
}

/** Hangs from the place this view takes, for as long as it is there. */
class MenuView(context: Context, appContext: AppContext) : ControlView(context, appContext) {
    var title by mutableStateOf<String?>(null)
    var groups by mutableStateOf(emptyList<List<MenuItemRecord>>())
    private val onPick by EventDispatcher<Map<String, Int>>()
    private val onClosed by EventDispatcher<Unit>()

    @Composable
    override fun Control() {
        var open by remember { mutableStateOf(true) }
        LaunchedEffect(open) {
            if (open) return@LaunchedEffect
            // Until it has faded.
            delay(250)
            onClosed(Unit)
        }
        Box(Modifier.fillMaxSize()) {
            val tokens = LocalTokens.current
            DropdownMenuPopup(open, { open = false }) {
                val card = RoundedCornerShape(28.dp)
                DropdownMenuGroup(
                    MenuDefaults.groupShapes(card, card),
                    Modifier.widthIn(min = 224.dp),
                    containerColor = if (tokens.dark) tokens.surface else tokens.canvas,
                    shadowElevation = 10.dp,
                    contentPadding = PaddingValues(8.dp),
                ) {
                    title?.let { Text(it, Modifier.padding(start = 16.dp, end = 16.dp, top = 8.dp, bottom = 6.dp), tokens.muted, style = MaterialTheme.typography.labelLarge) }
                    groups.forEachIndexed { group, items ->
                        if (group > 0) HorizontalDivider(Modifier.padding(horizontal = 16.dp, vertical = 6.dp))
                        items.forEachIndexed { at, item ->
                            val color = if (item.destructive) MaterialTheme.colorScheme.error else tokens.foreground
                            DropdownMenuItem(
                                onClick = {
                                    if (!open) return@DropdownMenuItem
                                    open = false
                                    onPick(mapOf("group" to group, "at" to at))
                                },
                                text = { Text(item.text, style = MaterialTheme.typography.bodyLarge) },
                                shape = RoundedCornerShape(50),
                                modifier = Modifier.heightIn(min = 52.dp),
                                leadingIcon = { SvgIcon(item.icon, 22.dp) },
                                colors = MenuDefaults.itemColors(textColor = color, leadingIconColor = color),
                            )
                        }
                    }
                }
            }
        }
    }
}
