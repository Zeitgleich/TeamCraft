package de.zeitgleich.teamcraft.ui

import android.content.Intent
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.focusable
import androidx.compose.runtime.Composable
import androidx.navigation.compose.currentBackStackEntryAsState
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.unit.dp
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.Modifier
import androidx.compose.ui.Alignment
import androidx.compose.runtime.setValue
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.key
import androidx.compose.material3.VerticalDivider
import androidx.compose.material3.Text
import androidx.compose.material3.MaterialTheme
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.background
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.remember
import androidx.navigation.NavType
import androidx.navigation.compose.NavHost
import androidx.navigation.compose.composable
import androidx.navigation.compose.rememberNavController
import androidx.navigation.navArgument
import kotlinx.coroutines.launch
import de.zeitgleich.teamcraft.R
import de.zeitgleich.teamcraft.core.ChatActions
import de.zeitgleich.teamcraft.core.ChatQueries
import de.zeitgleich.teamcraft.ui.theme.rememberScreenTransitions
import de.zeitgleich.teamcraft.ui.screens.BrowseScreen
import de.zeitgleich.teamcraft.ui.screens.DirectoryScreen
import de.zeitgleich.teamcraft.ui.screens.ChatListScreen
import de.zeitgleich.teamcraft.ui.screens.FloatingTabBar
import de.zeitgleich.teamcraft.ui.calendar.CalendarIntent
import de.zeitgleich.teamcraft.ui.theme.AppearancePrefs
import de.zeitgleich.teamcraft.ui.theme.ChatListLayout
import de.zeitgleich.teamcraft.ui.calendar.CalendarOpenRequest
import de.zeitgleich.teamcraft.ui.calendar.CalendarScreen
import de.zeitgleich.teamcraft.ui.calendar.CalendarToOpen
import de.zeitgleich.teamcraft.ui.screens.ConnectionStripBar
import de.zeitgleich.teamcraft.ui.screens.ConfirmServerScreen
import de.zeitgleich.teamcraft.ui.screens.ServerEntryScreen
import de.zeitgleich.teamcraft.ui.screens.ReportProblemScreen
import de.zeitgleich.teamcraft.ui.screens.DraftsAndSentScreen
import de.zeitgleich.teamcraft.ui.screens.FilesScreen
import de.zeitgleich.teamcraft.ui.screens.OpenedDraft
import de.zeitgleich.teamcraft.ui.screens.MeetingsScreen
import uniffi.teamcraft_ffi.AppLinkPlace
import uniffi.teamcraft_ffi.OpenedAppLink
import uniffi.teamcraft_ffi.OpenedAppLinkStep
import uniffi.teamcraft_ffi.openAppLink
import de.zeitgleich.teamcraft.ui.screens.SavedScreen
import de.zeitgleich.teamcraft.ui.screens.REMINDERS_TAB
import de.zeitgleich.teamcraft.ui.screens.ScheduledScreen
import de.zeitgleich.teamcraft.ui.screens.BrowseSpacesScreen
import de.zeitgleich.teamcraft.ui.screens.SpaceViewTab
import de.zeitgleich.teamcraft.ui.screens.SpaceViewsScreen
import de.zeitgleich.teamcraft.ui.screens.ThreadsScreen
import de.zeitgleich.teamcraft.ui.screens.ConversationScreen
import de.zeitgleich.teamcraft.ui.screens.DoNotDisturbScreen
import de.zeitgleich.teamcraft.ui.screens.NotificationDiagnosticsScreen
import de.zeitgleich.teamcraft.ui.screens.PushBatteryScreen
import de.zeitgleich.teamcraft.ui.screens.EnrollScreen
import de.zeitgleich.teamcraft.ui.screens.LinkRequestPrompts
import de.zeitgleich.teamcraft.ui.screens.LinkThisDeviceScreen
import de.zeitgleich.teamcraft.ui.screens.LoginScreen
import de.zeitgleich.teamcraft.ui.screens.MessageScreen
import de.zeitgleich.teamcraft.ui.screens.OrgRecoveryScreen
import de.zeitgleich.teamcraft.ui.screens.SearchScreen
import de.zeitgleich.teamcraft.ui.screens.SettingsScreen
import de.zeitgleich.teamcraft.ui.screens.CrashReportsNotice
import de.zeitgleich.teamcraft.ui.screens.SharePickerScreen
import de.zeitgleich.teamcraft.ui.screens.ShareWaitingNotice
import de.zeitgleich.teamcraft.ui.screens.StoreRecoveryScreen
import de.zeitgleich.teamcraft.ui.screens.ThreadScreen
import de.zeitgleich.teamcraft.ui.screens.findActivity

@Composable
fun AppRoot(
  viewModel: MainViewModel,
  maybeConversationToOpen: String?,
  onConversationOpened: () -> Unit,
  maybeShare: ShareState?,
  maybeAppLink: String?,
  onAppLinkHandled: () -> Unit,
  onLogin: (Intent) -> Unit,
) {
  val state by viewModel.appState.collectAsState()
  val isBusy by viewModel.isBusy.collectAsState()
  val brand by viewModel.loginBrand.collectAsState()
  val brandIcons by viewModel.brandIcons.collectAsState()
  val maybeServer by viewModel.server.collectAsState()
  val isServerLocked by viewModel.isServerLocked.collectAsState()
  val isServerFromLink by viewModel.isServerFromLink.collectAsState()
  val maybeLinkServer by viewModel.linkServer.collectAsState()
  val maybeSignInPage by viewModel.signInPage.collectAsState()
  val maybeSsoIcon by viewModel.ssoIcon.collectAsState()
  val isDark = isSystemInDarkTheme()
  val scope = rememberCoroutineScope()
  val context = LocalContext.current
  // What the core makes of a link, with the server in use; a question doesn't come back after "Sign in
  // there", while the user is on the way to the account it asked about.
  var isSigningInForLink by remember(maybeAppLink) { mutableStateOf(false) }
  val maybeOpenedLink = remember(maybeAppLink, maybeLinkServer) {
    maybeLinkServer?.let { server -> maybeAppLink?.let { openAppLink(it, server.maybeOrigin, server.isLocked) } }
  }
  // The question being read stays until it is answered: a link arriving meanwhile doesn't swap it, so
  // what the user answers is what they read.
  var maybeQuestion by remember { mutableStateOf<OpenedAppLink?>(null) }
  LaunchedEffect(maybeAppLink, maybeOpenedLink, state == AppState.Starting, isSigningInForLink) {
    // Not a link after all: nothing to do, nothing to say.
    if (maybeAppLink != null && maybeLinkServer != null && maybeOpenedLink == null) onAppLinkHandled()
    if (maybeQuestion == null) {
      maybeQuestion = dueLinkQuestion(maybeOpenedLink, state == AppState.Starting, isSigningInForLink)
    }
  }
  Box(Modifier.fillMaxSize()) {
    maybeQuestion?.let { question ->
      AppLinkQuestion(
        link = question,
        onSignIn = { host ->
          maybeQuestion = null
          isSigningInForLink = true
          viewModel.submitServerFromLink(host)
        },
        onBrowser = {
          maybeQuestion = null
          question.maybeWebUrl?.let { url ->
            if (!openInBrowser(context, url)) viewModel.showFailure(R.string.app_link_no_browser)
          }
          onAppLinkHandled()
        },
        onCancel = {
          maybeQuestion = null
          onAppLinkHandled()
        },
      )
    }
    when (val current = state) {
      // The loading mark (MainActivity) stands in for this screen.
      AppState.Starting -> Unit
      is AppState.NeedsServer -> ServerEntryScreen(
        prefill = current.prefill,
        maybeError = current.maybeError,
        isLocked = current.isLocked,
        isBusy = isBusy,
        onSubmit = viewModel::submitServer,
      )
      is AppState.ConfirmServer -> ConfirmServerScreen(
        checked = current.checked,
        isFromLink = isServerFromLink,
        maybeBrand = brand,
        maybeLogo = remember(brand, isDark) { viewModel.brandLogo(isDark) },
        isBusy = isBusy,
        onContinue = {
          scope.launch {
            if (viewModel.confirmServer()) viewModel.loginIntent()?.let(onLogin)
          }
        },
        maybeOnOtherServer = if (isServerLocked) null else viewModel::useAnotherServer,
      )
      is AppState.SignedOut -> LoginScreen(
        maybeBrand = brand,
        maybeLogo = remember(brand, isDark) { viewModel.brandLogo(isDark) },
        maybeIcon = brandIcons?.forTheme(isDark),
        maybePage = maybeSignInPage,
        maybeSsoIcon = maybeSsoIcon,
        serverHost = maybeServer?.address?.host.orEmpty(),
        maybeError = current.maybeError,
        maybeErrorCode = current.maybeErrorCode,
        isBusy = isBusy,
        onSso = { scope.launch { viewModel.loginIntent()?.let(onLogin) } },
        onLocal = viewModel::signInLocal,
        maybeOnChangeServer = if (isServerLocked) null else ({ viewModel.changeServer() }),
      )
      is AppState.NeedsEnrollment -> EnrollScreen(
        hasExistingIdentity = current.hasExistingIdentity,
        maybeError = current.maybeError,
        isBusy = isBusy,
        serverHost = maybeServer?.address?.host.orEmpty(),
        onEnrollWithKit = viewModel::enrollWithRecoveryKit,
        onUnlock = viewModel::enroll,
        onLink = { viewModel.linkThisDevice() },
        onOrgRecovery = viewModel::recoverThroughOrganization,
      )
      is AppState.RecoveringThroughOrganization -> OrgRecoveryScreen(
        code = current.code,
        maybeError = current.maybeError,
        isBusy = isBusy,
        serverHost = maybeServer?.address?.host.orEmpty(),
        onFinish = viewModel::finishOrgRecovery,
        onCancel = viewModel::cancelLinking,
      )
      is AppState.LinkingThisDevice -> LinkThisDeviceScreen(
        state = current,
        onAskOtherDevices = viewModel::askOtherDevices,
        onScanned = viewModel::linkScannedCode,
        // The default browser; the address holds the code's key in its fragment (#2783).
        onApproveInBrowser = { viewModel.browserLinkPage()?.let { openLinkPage(context, it) } ?: false },
        onCancel = viewModel::cancelLinking,
      )
      is AppState.Failed -> MessageScreen(message = current.error, onRetry = viewModel::refresh)
      is AppState.StoreUnreadable -> StoreRecoveryScreen(
        problem = current.problem,
        maybeError = current.maybeError,
        isBusy = isBusy,
        onReset = viewModel::resetStore,
        onRetry = viewModel::retryStore,
        onSignOut = viewModel::signOut,
      )
      is AppState.Ready -> {
        ReadyNavigation(
          viewModel,
          current,
          maybeConversationToOpen,
          onConversationOpened,
          maybeShare,
          maybeOpenedLink?.takeIf { it.step == OpenedAppLinkStep.Navigate },
          onAppLinkHandled,
        )
        LinkRequestPrompts(viewModel, Modifier.align(Alignment.TopCenter))
        // The connection state, over every signed-in screen: one strip along the top edge.
        ConnectionStripBar(Modifier.align(Alignment.TopCenter))
      }
    }
    // Before the signed-in screens a share waits: say so, and that it isn't lost.
    if (maybeShare != null && state != AppState.Starting && state !is AppState.Ready) {
      ShareWaitingNotice(onDiscard = viewModel::discardShare, Modifier.align(Alignment.TopCenter))
    }
  }
}

@Composable
private fun ReadyNavigation(
  viewModel: MainViewModel,
  account: AppState.Ready,
  maybeConversationToOpen: String?,
  onConversationOpened: () -> Unit,
  maybeShare: ShareState?,
  maybeOpenedLink: OpenedAppLink?,
  onAppLinkHandled: () -> Unit,
) {
  val navigation = rememberNavController()
  val scope = rememberCoroutineScope()
  // The conversation a share opened, until it is left (its back stack entry).
  var maybeShareEntry by rememberSaveable { mutableStateOf<String?>(null) }
  val context = LocalContext.current
  var maybeMeetingLinkUrl by remember { mutableStateOf<String?>(null) }
  // Wide windows (tablets, unfolded foldables, landscape) show the conversation next to the list.
  val isWide = LocalConfiguration.current.screenWidthDp >= TWO_PANE_MIN_WIDTH_DP
  // The conversation next to the list in a wide window; here, so an entry from outside can set it.
  var maybeSelected by rememberSaveable { mutableStateOf<String?>(null) }
  // The main navigation's tab; here, so a reminder notification can open the calendar.
  var mainTab by rememberSaveable { mutableStateOf(ChatTab.Home) }
  var maybeCalendarOpen by remember { mutableStateOf<CalendarOpenRequest?>(null) }
  // A notification, bubble or link: the conversation replaces what was open, Back leads to the list
  // (#2240). A wide window shows it next to the list.
  val openConversationFromOutside: (String) -> Unit = { id ->
    if (isWide) {
      navigation.showHomeFromOutside()
      maybeSelected = id
    } else {
      navigation.openFromOutside("conversation/$id")
    }
  }
  // A message link: open its conversation (or thread) at the message, if readable here. One in a
  // message replaces the chats on the stack; one from outside replaces everything above the list.
  val openPermalink: (String, OpenOrigin) -> Unit = { link, origin ->
    scope.launch {
      val maybeTarget = viewModel.resolvePermalink(link)
      when {
        maybeTarget == null -> viewModel.showFailure(R.string.permalink_unavailable)
        else -> {
          if (origin == OpenOrigin.Outside) navigation.showHomeFromOutside()
          navigation.openChatAt(maybeTarget.conversation, maybeTarget.maybeThread, maybeFocus = maybeTarget.message)
        }
      }
    }
  }
  val openPermalinkInApp: (String) -> Unit = { link -> openPermalink(link, OpenOrigin.InApp) }
  LaunchedEffect(maybeOpenedLink) {
    val link = maybeOpenedLink ?: return@LaunchedEffect
    when (val place = link.place) {
      AppLinkPlace.Home -> {
        navigation.showHomeFromOutside()
        maybeSelected = null
      }
      AppLinkPlace.None -> Unit
      // Only one this device knows: a link can name any ID, and the screen would stay blank.
      is AppLinkPlace.Conversation ->
        if (viewModel.conversations().any { it.id == place.conversationId }) {
          openConversationFromOutside(place.conversationId)
        } else {
          viewModel.showFailure(R.string.app_link_conversation_unavailable)
        }
      is AppLinkPlace.Permalink -> openPermalink(place.link, OpenOrigin.Outside)
      // Doesn't swap the question if one is open.
      AppLinkPlace.Meeting -> if (maybeMeetingLinkUrl == null) maybeMeetingLinkUrl = link.maybeWebUrl
    }
    onAppLinkHandled()
  }
  maybeMeetingLinkUrl?.let { url ->
    MeetingLinkQuestion(
      onMeetings = {
        maybeMeetingLinkUrl = null
        navigation.openFromOutside("meetings")
      },
      onBrowser = {
        maybeMeetingLinkUrl = null
        if (!openInBrowser(context, url)) viewModel.showFailure(R.string.app_link_no_browser)
      },
      onCancel = { maybeMeetingLinkUrl = null },
    )
  }
  // An app icon shortcut (#2061): taken once, whatever the screen the app was left on.
  val maybeShortcut by LaunchShortcut.pending.collectAsState()
  LaunchedEffect(maybeShortcut) {
    maybeShortcut?.let {
      LaunchShortcut.pending.value = null
      navigation.openFromOutside(it.route)
    }
  }
  LaunchedEffect(maybeConversationToOpen) {
    maybeConversationToOpen?.let {
      // A notification opened it: it has news the kept feed lacks, so the feed opens with its first
      // read, at the unread line, not at the end it showed last (issue #1425).
      viewModel.forgetFeedSeed(it)
      openConversationFromOutside(it)
      onConversationOpened()
    }
  }
  // A reminder notification (docs/calendar.md §8.1): the entry in the calendar, a meeting's call or its chat.
  val maybeCalendarIntent by CalendarToOpen.pending.collectAsState()
  LaunchedEffect(maybeCalendarIntent) {
    val calendarIntent = maybeCalendarIntent ?: return@LaunchedEffect
    CalendarToOpen.pending.value = null
    when (calendarIntent) {
      is CalendarIntent.Open -> {
        navigation.showHomeFromOutside()
        mainTab = ChatTab.Calendar
        maybeCalendarOpen = calendarIntent.request
      }
      CalendarIntent.Show -> {
        navigation.showHomeFromOutside()
        mainTab = ChatTab.Calendar
      }
      is CalendarIntent.Join, is CalendarIntent.OpenChat -> {
        val meetingId = if (calendarIntent is CalendarIntent.Join) calendarIntent.meetingId else (calendarIntent as CalendarIntent.OpenChat).meetingId
        val maybeMeeting = viewModel.readChat { meetings() }?.firstOrNull { it.id == meetingId }
        when {
          maybeMeeting == null -> viewModel.showFailure(R.string.calendar_meeting_unavailable)
          calendarIntent is CalendarIntent.Join -> viewModel.joinMeeting(maybeMeeting)
          else -> openConversationFromOutside(maybeMeeting.conversationId)
        }
      }
    }
  }
  // A tapped reminder (docs/reminders.md): its message, and it is done with; a note, or a message the
  // user can't open any more, shows in the list, where it can still be changed.
  val maybeReminder by RemindersToOpen.pending.collectAsState()
  LaunchedEffect(maybeReminder) {
    val id = maybeReminder ?: return@LaunchedEffect
    RemindersToOpen.pending.value = null
    val maybeSubject = viewModel.readChat { query(ChatQueries.reminders()).ownReminders }?.reminders?.firstOrNull { it.id == id }?.subject
    if (maybeSubject?.canOpen == true) {
      viewModel.act(ChatActions.dismissReminder(id))
      navigation.showHomeFromOutside()
      navigation.openMessage(maybeSubject)
    } else {
      navigation.openFromOutside("saved?tab=$REMINDERS_TAB")
    }
  }
  val maybeShareId = (maybeShare as? ShareState.Ready)?.share?.id
  LaunchedEffect(maybeShare != null, maybeShareId) {
    // Over the list, so Back from the picker leads there; not again over itself (a rotation).
    if (maybeShare != null && navigation.currentDestination?.route != "share") navigation.openFromOutside("share")
  }
  CrashReportsNotice(viewModel.crashReports, onSettings = { navigation.navigate("settings/security") })
  val transitions = rememberScreenTransitions()
  // Hardware keyboard (#2075): the shortcuts that work on every screen. The root holds the focus
  // until a field takes it, so the keys arrive without one.
  val rootFocus = remember { FocusRequester() }
  LaunchedEffect(Unit) { runCatching { rootFocus.requestFocus() } }
  val currentEntry by navigation.currentBackStackEntryAsState()
  val currentRoute = currentEntry?.destination?.route
  val currentConversation = currentEntry?.arguments?.getString("id").takeIf { currentRoute?.startsWith("conversation/") == true }
  NavHost(
    modifier = Modifier
      .focusRequester(rootFocus)
      .focusable()
      .onPreviewKeyEvent { event ->
        when (shortcutFor(event)) {
          ShortcutAction.Search -> {
            if (currentRoute?.startsWith("search") != true) navigation.navigate("search") { launchSingleTop = true }
            true
          }
          ShortcutAction.NextUnread -> {
            val order = viewModel.chatList.value.maybeConversations.orEmpty().map { it.id to it.unreadCount.toInt() }
            nextUnreadAfter(order, currentConversation)?.let { navigation.openConversation(it) }
            true
          }
          ShortcutAction.Close -> currentRoute != HOME_ROUTE && navigation.popBackStack()
          null -> false
        }
      },
    navController = navigation,
    startDestination = HOME_ROUTE,
    enterTransition = { transitions.enter },
    exitTransition = { transitions.exit },
    popEnterTransition = { transitions.popEnter },
    popExitTransition = { transitions.popExit },
  ) {
    composable(HOME_ROUTE) {
      LaunchedEffect(isWide) {
        // Folded or rotated to narrow: the open conversation stays open, as a screen of its own.
        val selected = maybeSelected
        if (!isWide && selected != null) {
          maybeSelected = null
          navigation.openConversation(selected)
        }
      }
      BackHandler(enabled = mainTab == ChatTab.Calendar) { mainTab = ChatTab.Home }
      if (mainTab == ChatTab.Calendar) {
        val attentionTotals by viewModel.attentionTotals.collectAsState()
        val layout by remember { AppearancePrefs.prefs(context).chatListLayout }.collectAsState()
        CalendarScreen(
          viewModel = viewModel,
          tabBar = { modifier ->
            FloatingTabBar(
              selected = ChatTab.Calendar,
              isList = layout == ChatListLayout.List,
              totals = attentionTotals,
              joinRequestCount = 0,
              onSelect = { mainTab = it },
              modifier = modifier,
            )
          },
          onOpenEntry = maybeCalendarOpen,
          onEntryOpened = { maybeCalendarOpen = null },
        )
        return@composable
      }
      val list = @Composable {
        ChatListScreen(
          viewModel = viewModel,
          accountUserId = account.userId,
          accountName = account.displayName,
          onOpen = { if (isWide) maybeSelected = it else navigation.openConversation(it) },
          onSettings = { navigation.navigate("settings") },
          onNavigate = { route -> navigation.navigate(route) },
          maybeSelectedId = maybeSelected.takeIf { isWide },
          tab = mainTab,
          onTab = { mainTab = it },
        )
      }
      if (!isWide) {
        list()
      } else {
        Row(Modifier.fillMaxSize()) {
          Box(Modifier.width(LIST_PANE_WIDTH_DP.dp).fillMaxHeight()) { list() }
          VerticalDivider()
          Box(Modifier.weight(1f).fillMaxHeight()) {
            when (val selected = maybeSelected) {
              null -> NoConversationSelected()
              else -> key(selected) {
                ConversationScreen(
                  viewModel = viewModel,
                  conversationId = selected,
                  onOpenThread = { threadId -> navigation.openThread(selected, threadId) },
                  onOpenFiles = { navigation.navigate("files/$selected") },
                  onBack = { maybeSelected = null },
                  onOpenPermalink = openPermalinkInApp,
                  onOpenConversation = { maybeSelected = it },
                )
              }
            }
          }
        }
      }
    }
    composable(
      "conversation/{id}?focus={focus}",
      arguments = listOf(navArgument("id") { type = NavType.StringType }, focusArgument()),
    ) { entry ->
      val conversationId = entry.arguments?.getString("id").orEmpty()
      // A share's conversation: Back goes back to the app that shared, as the share sheet expects;
      // the app stays where it was, at the chat list.
      val isFromShare = entry.id == maybeShareEntry
      val back = {
        navigation.popBackStack()
        if (isFromShare) {
          maybeShareEntry = null
          context.findActivity()?.moveTaskToBack(true)
        }
      }
      BackHandler(enabled = isFromShare) { back() }
      ConversationScreen(
        viewModel = viewModel,
        conversationId = conversationId,
        onOpenThread = { threadId -> navigation.openThread(conversationId, threadId) },
        onOpenFiles = { navigation.navigate("files/$conversationId") },
        onBack = { back() },
        maybeFocusMessage = entry.arguments?.getString("focus"),
        onOpenPermalink = openPermalinkInApp,
        onOpenConversation = { navigation.openConversation(it) },
      )
    }
    composable(
      "thread/{conversation}/{thread}?focus={focus}",
      arguments = listOf(
        navArgument("conversation") { type = NavType.StringType },
        navArgument("thread") { type = NavType.StringType },
        focusArgument(),
      ),
    ) { entry ->
      ThreadScreen(
        viewModel = viewModel,
        conversationId = entry.arguments?.getString("conversation").orEmpty(),
        threadId = entry.arguments?.getString("thread").orEmpty(),
        onBack = { navigation.popBackStack() },
        maybeFocusMessage = entry.arguments?.getString("focus"),
        onOpenPermalink = openPermalinkInApp,
      )
    }
    // Home's search hands its text over (#2389): "search messages for …".
    composable("search?query={query}", arguments = listOf(navArgument("query") { type = NavType.StringType; defaultValue = "" })) { entry ->
      SearchScreen(
        viewModel = viewModel,
        initialQuery = entry.arguments?.getString("query").orEmpty(),
        // At the message, flashed, in its thread when it is in one (#2003).
        onOpen = { hit ->
          navigation.openChatAt(hit.message.conversation, hit.message.maybeThread, maybeFocus = hit.message.id)
        },
        onBack = { navigation.popBackStack() },
      )
    }
    composable("threads") {
      ThreadsScreen(
        viewModel = viewModel,
        onOpenThread = { conversation, thread -> navigation.openThread(conversation, thread) },
        onBack = { navigation.popBackStack() },
      )
    }
    composable("scheduled") {
      ScheduledScreen(viewModel = viewModel, onOpen = { navigation.openConversation(it) }, onBack = { navigation.popBackStack() })
    }
    composable("drafts") {
      DraftsAndSentScreen(
        viewModel = viewModel,
        onOpenDraft = { draft ->
          OpenedDraft.current.value = OpenedDraft.Target(draft.conversation, draft.maybeThread)
          navigation.openChatAt(draft.conversation, draft.maybeThread, maybeFocus = null)
        },
        onOpenSent = { item ->
          navigation.openChatAt(item.conversation, item.maybeThread, maybeFocus = item.message)
        },
        onBack = { navigation.popBackStack() },
      )
    }
    composable("spaces/browse") {
      BrowseSpacesScreen(viewModel = viewModel, onBack = { navigation.popBackStack() })
    }
    composable("saved?tab={tab}", arguments = listOf(navArgument("tab") { type = NavType.IntType; defaultValue = 0 })) { entry ->
      SavedScreen(
        viewModel = viewModel,
        onOpen = { navigation.openConversation(it) },
        onOpenMessage = { navigation.openMessage(it) },
        onBack = { navigation.popBackStack() },
        initialTab = entry.arguments?.getInt("tab") ?: 0,
      )
    }
    composable(
      "browse?people={people}&space={space}",
      arguments = listOf(
        navArgument("people") { type = NavType.BoolType; defaultValue = false },
        navArgument("space") { type = NavType.StringType; nullable = true; defaultValue = null },
      ),
    ) { entry ->
      BrowseScreen(
        viewModel = viewModel,
        onOpen = { navigation.openConversation(it) },
        onBack = { navigation.popBackStack() },
        isPeopleFirst = entry.arguments?.getBoolean("people") == true,
        maybeInitialSpaceId = entry.arguments?.getString("space"),
      )
    }
    composable("directory") {
      DirectoryScreen(viewModel = viewModel, onOpen = { navigation.openConversation(it) }, onBack = { navigation.popBackStack() })
    }
    composable("meetings") {
      MeetingsScreen(viewModel = viewModel, onBack = { navigation.popBackStack() })
    }
    composable(
      "space/{id}?tab={tab}",
      arguments = listOf(
        navArgument("id") { type = NavType.StringType },
        navArgument("tab") { type = NavType.StringType; nullable = true; defaultValue = null },
      ),
    ) { entry ->
      SpaceViewsScreen(
        viewModel = viewModel,
        initialSpaceId = entry.arguments?.getString("id").orEmpty(),
        initialTab = SpaceViewTab.entries.firstOrNull { it.name == entry.arguments?.getString("tab") } ?: SpaceViewTab.People,
        onOpen = { navigation.openConversation(it) },
        onBack = { navigation.popBackStack() },
      )
    }
    composable("files/{id}", arguments = listOf(navArgument("id") { type = NavType.StringType })) { entry ->
      FilesScreen(
        viewModel = viewModel,
        conversationId = entry.arguments?.getString("id").orEmpty(),
        onBack = { navigation.popBackStack() },
      )
    }
    composable("share") { entry ->
      val content = maybeShare
      if (content == null) {
        // Only while the picker is on top: on its way out (the pick opened a conversation) the
        // share is gone too, and popping then closed the conversation it opened.
        LaunchedEffect(Unit) {
          if (navigation.currentBackStackEntry?.id == entry.id) navigation.popBackStack()
        }
      } else {
        SharePickerScreen(
          viewModel = viewModel,
          state = content,
          onPick = { share, conversation ->
            // Once per share: a second pick would open the conversation again.
            if (PendingShare.offer(conversation, share)) {
              viewModel.handOverShare(share)
              navigation.navigate("conversation/$conversation") {
                popUpTo(HOME_ROUTE)
                launchSingleTop = true
              }
              maybeShareEntry = navigation.currentBackStackEntry?.id
            }
          },
          onBack = {
            viewModel.discardShare()
            navigation.popBackStack()
          },
        )
      }
    }
    composable("settings") {
      SettingsScreen(
        viewModel = viewModel,
        account = account,
        onBack = { navigation.popBackStack() },
        onDnd = { navigation.navigate("dnd") },
        onDiagnostics = { navigation.navigate("notification_diagnostics") },
        onReportProblem = { navigation.navigate("report_problem") },
      )
    }
    // The crash reports notice's way to the privacy switch.
    composable("settings/security") {
      SettingsScreen(
        viewModel = viewModel,
        account = account,
        onBack = { navigation.popBackStack() },
        onDnd = { navigation.navigate("dnd") },
        onDiagnostics = { navigation.navigate("notification_diagnostics") },
        onReportProblem = { navigation.navigate("report_problem") },
        opensSecurity = true,
      )
    }
    composable("report_problem") {
      ReportProblemScreen(viewModel = viewModel, account = account, onBack = { navigation.popBackStack() })
    }
    composable("dnd") {
      DoNotDisturbScreen(viewModel = viewModel, account = account, onBack = { navigation.popBackStack() })
    }
    composable("notification_diagnostics") {
      NotificationDiagnosticsScreen(
        viewModel = viewModel,
        account = account,
        onBattery = { navigation.navigate("push_battery") },
        onDnd = { navigation.navigate("dnd") },
        onBack = { navigation.popBackStack() },
      )
    }
    composable("push_battery") {
      PushBatteryScreen(viewModel = viewModel, onBack = { navigation.popBackStack() })
    }
  }
}

/** The message to open a conversation or thread at (from a message link); absent otherwise. */
private fun focusArgument() = navArgument("focus") {
  type = NavType.StringType
  nullable = true
  defaultValue = null
}

/** From this window width on, the chat list and the open conversation share the screen. */
private const val TWO_PANE_MIN_WIDTH_DP = 720
private const val LIST_PANE_WIDTH_DP = 360

@Composable
private fun NoConversationSelected() {
  Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background), contentAlignment = Alignment.Center) {
    Text(
      stringResource(R.string.no_conversation_selected),
      style = MaterialTheme.typography.bodyLarge,
      color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
  }
}
