<script lang="ts">
  import { onMount, tick } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { homeDir } from "@tauri-apps/api/path";
  import TitleBar from "./TitleBar.svelte";
  import ResizeHandles from "./ResizeHandles.svelte";
  import SessionTree from "./SessionTree.svelte";
  import SidebarResizer from "./SidebarResizer.svelte";
  import TabStrip from "./TabStrip.svelte";
  import PaneGrid from "./PaneGrid.svelte";
  import EmptyMainArea from "./EmptyMainArea.svelte";
  import SshConnectDialog from "./SshConnectDialog.svelte";
  import SerialConnectDialog from "./SerialConnectDialog.svelte";
  import ShellConnectDialog from "./ShellConnectDialog.svelte";
  import NewSessionDialog from "./NewSessionDialog.svelte";
  import SftpPanel from "./SftpPanel.svelte";
  import SettingsPanel from "./SettingsPanel.svelte";
  import { THERBBT_COLORS, THERBBT_THEME_ID } from "../therbbtTheme";
  import ShortcutsPanel from "./ShortcutsPanel.svelte";
  import NewSessionButton from "./NewSessionButton.svelte";
  import SaveAsDialog from "./SaveAsDialog.svelte";
  import UpdateToast from "./UpdateToast.svelte";
  import UpdateDialog from "./UpdateDialog.svelte";
  import { check as checkForUpdate, type Update } from "@tauri-apps/plugin-updater";
  import ContextMenu, { type ContextMenuItem } from "./ContextMenu.svelte";
  import CommandPalette, { type PaletteItem, type PaletteStep } from "./CommandPalette.svelte";
  import SlimTabs from "./SlimTabs.svelte";
  import ActionDialog from "./ActionDialog.svelte";
  import { SHORTCUTS, matchShortcut, type ShortcutId } from "../shortcuts";
  import type {
    Protocol,
    SessionState,
    SessionOptions,
    SshConnectOptions,
    SerialConnectOptions,
    ShellConnectOptions,
    RdpConnectOptions,
    SaveSessionInput,
    SavedSession,
    Group,
    FolderAction,
    SaveActionInput,
    HopConfig,
    TerminalColors,
  } from "../bridge";
  import {
    getConfig,
    saveConfig,
    saveSession,
    deleteSession,
    resolveSessionSecret,
    saveGroup,
    deleteGroup,
    setGroupCollapsed,
    setGroupSlug,
    reorderSession,
    reorderGroup,
    saveAction,
    deleteAction,
    runStatusCheck,
  } from "../bridge";
  import { nextAvailableNumber } from "../tabNumbering";
  import { collapseHome, expandHome, pathWithin } from "../cwd";
  import { terminalAppearanceVersion } from "../terminalAppearance";
  import {
    collectPaneIds,
    displayTitle,
    insertSplit,
    removePane,
    updateSplitSizes,
    usedShellNumbers,
    type PaneLayout,
    type PaneState,
    type SplitDirection,
  } from "../panes";

  interface Tab {
    id: string; // local tab id, stable across the session's lifetime
    title: string;
    /** Once the user renames a tab, session-driven title updates stop overwriting it. */
    renamed?: boolean;
    layout: PaneLayout;
    /** Which pane in this tab is the split target / shows the accent focus
     * outline — distinct from `active`-ness, which is about the owning tab. */
    activePaneId: string;
  }

  /** A folder action's running check's answer - see FolderAction. */
  type ActionStatus = "running" | "stopped" | "unknown";
  const STATUS_POLL_MS = 5000;
  /** Extra checks after clicking an action, so the button flips soon after
   * an `up -d` or `down` finishes instead of on the next poll. */
  const STATUS_RECHECK_MS = [1000, 3000];

  let tabs: Tab[] = [];
  let panes: Record<string, PaneState> = {};
  let activeTabId: string | null = null;
  let showSshDialog = false;
  let showSerialDialog = false;
  let showShellPresetDialog = false;
  // Create-only - see NewSessionDialog.svelte. Editing an existing saved
  // session still goes through the three flags above (SSH/Serial/Shell -
  // RDP has no edit path, so it has no equivalent here at all anymore).
  let showNewSessionDialog = false;
  let newSessionInitialType: "ssh" | "rdp" | "shell" | "serial" = "ssh";
  // "Save as session" from a tab's right-click menu — saves whichever pane
  // is currently active within that tab (the one with the split focus
  // outline), regardless of whether it's a split tab or a single pane.
  let showSaveAsDialog = false;
  let saveAsPane: PaneState | null = null;
  let saveAsSuggestedName = "";
  let showSftpPanel = false;
  let showSettingsPanel = false;
  let showShortcutsPanel = false;
  let contextMenu: { x: number; y: number; items: ContextMenuItem[] } | null = null;
  let sessions: SavedSession[] = [];
  let groups: Group[] = [];
  let actions: FolderAction[] = [];
  // This machine's home, for `~` in a local pane's paths.
  let localHome: string | null = null;
  let showActionDialog = false;
  let ranActionId: string | null = null;
  let ranActionTimer: ReturnType<typeof setTimeout> | undefined;
  // Results of folder actions' running checks, by statusKey(): one per
  // pane, directory and action, so switching panes never shows another
  // pane's answer.
  let actionStatuses: Record<string, ActionStatus> = {};
  const statusChecksInFlight = new Set<string>();
  let statusPollTimer: ReturnType<typeof setInterval> | undefined;
  let statusRecheckTimers: ReturnType<typeof setTimeout>[] = [];
  let editingAction: FolderAction | null = null;
  let editingSshSession: SavedSession | null = null;
  let editingSerialSession: SavedSession | null = null;
  let editingShellSession: SavedSession | null = null;
  let sidebarWidth = 260;
  // Keyed by tab id, one live PaneGrid instance per open tab (inactive tabs
  // stay mounted, just hidden - see the .tab-panes each-block below) - only
  // used to reach reconnectTab's target pane, never read reactively.
  let paneGridRefs: Record<string, PaneGrid> = {};
  const SIDEBAR_VISIBLE_KEY = "hop.sidebarVisible";

  // True while the window is maximized, fullscreen, or WM-snapped to a
  // screen half — see TitleBar.svelte's updateSquared for the detection.
  let titleBarSquared = false;
  // Windows only, set once at startup (see platform_name in main.rs).
  // WebView2's transparent-window compositing doesn't blend cleanly with
  // DWM there — instead of a soft shadow it shows a solid-looking gap with
  // a hard edge, so tauri.windows.conf.json turns transparency off for
  // that platform and this keeps the frontend's shell flush with the
  // (now opaque) window to match, the same as a squared/maximized window.
  let isWindows = false;
  $: windowSquared = titleBarSquared || isWindows;
  // The shell's shadow margin is a CSS custom property (inherited by every
  // overlay/dialog's own `inset`, not just .app-shell — see tokens.css)
  // rather than a class-scoped value, since dialogs render as App.svelte
  // siblings outside .app-shell and wouldn't otherwise see a scoped one.
  // Squaring off collapses it to 0 so nothing leaves a gap against a
  // maximized/snapped window's true edges.
  $: if (typeof document !== "undefined") {
    document.documentElement.style.setProperty("--window-shadow-margin", windowSquared ? "0px" : "1px");
  }
  // Defaults true (visible) - only an explicit "false" ever written by
  // toggleSidebar() below should hide it on next launch.
  let sidebarVisible = typeof window === "undefined" ? true : window.localStorage.getItem(SIDEBAR_VISIBLE_KEY) !== "false";
  let config: HopConfig | null = null;

  // Keyboard-first layout: no title bar, buttons or sidebar - a slim tab
  // line, hotkeys (shortcuts.ts) and the command palette instead. On by
  // default under a tiling compositor (Hyprland), where the window is
  // placed and sized by the compositor and driven from the keyboard;
  // Settings can force it on or off anywhere.
  let tilingWm = false;
  $: keyboardUi = config?.settings.keyboardUi ?? tilingWm;
  // The shell stays hidden until the config and tilingWm are in, so the
  // first frame isn't the regular layout flashing before the keyboard one.
  let layoutReady = false;
  let paletteStep: PaletteStep | null = null;

  function toggleSidebar() {
    sidebarVisible = !sidebarVisible;
    window.localStorage.setItem(SIDEBAR_VISIBLE_KEY, String(sidebarVisible));
  }

  // --- Auto-update -------------------------------------------------------
  const DISMISSED_UPDATE_VERSION_KEY = "hop.dismissedUpdateVersion";
  let availableUpdate: Update | null = null;
  let canSelfUpdate = false;
  let updateDetailsOpen = false;
  let dismissedUpdateVersion: string | null =
    typeof window === "undefined" ? null : window.localStorage.getItem(DISMISSED_UPDATE_VERSION_KEY);
  $: showUpdateToast = availableUpdate !== null && availableUpdate.version !== dismissedUpdateVersion;

  // Checked once on startup only (never polled/re-run while the app is
  // open) - failures (no internet, GitHub unreachable, etc.) are swallowed
  // silently since a missed check just means no toast shows, never
  // anything that blocks using the app.
  async function checkForAppUpdate() {
    try {
      const update = await checkForUpdate();
      if (update) availableUpdate = update;
    } catch (err) {
      console.error("Update check failed", err);
    }
  }

  function dismissUpdate() {
    if (!availableUpdate) return;
    dismissedUpdateVersion = availableUpdate.version;
    window.localStorage.setItem(DISMISSED_UPDATE_VERSION_KEY, availableUpdate.version);
    updateDetailsOpen = false;
  }

  // Manual "Check for updates" from Settings - unlike the silent startup
  // check, errors are left to propagate so Settings can show them, and the
  // dialog (with the changelog) opens immediately on top of Settings if
  // something is found, rather than waiting to be clicked from a toast.
  async function checkForUpdateManually(): Promise<boolean> {
    const update = await checkForUpdate();
    if (update) {
      availableUpdate = update;
      updateDetailsOpen = true;
    }
    return !!update;
  }

  $: activeTab = tabs.find((t) => t.id === activeTabId) ?? null;
  // What the tab strip / slim tab line show per tab - see folderSlugForPane
  // for why sessions and groups are passed in rather than closed over.
  $: tabSummaries = tabs.map((t) => ({
    id: t.id,
    title: displayTitle(t, panes[t.activePaneId]),
    state: panes[t.activePaneId]?.state ?? "disconnected",
    protocol: panes[t.activePaneId]?.protocol,
    folderSlug: folderSlugForPane(panes[t.activePaneId], sessions, groups),
  }));
  $: activePane = activeTab ? (panes[activeTab.activePaneId] ?? null) : null;
  // Saved session id -> the first tab with a pane connected through it, so
  // the session pickers can tell what's already open and jump there.
  $: openSessionTabs = tabs.reduce<Record<string, string>>((open, tab) => {
    for (const paneId of collectPaneIds(tab.layout)) {
      const savedId = panes[paneId]?.savedSessionId;
      if (savedId && !open[savedId]) open[savedId] = tab.id;
    }
    return open;
  }, {});
  // The folder actions to show in the status line: those with a path the
  // active pane's working directory is in (or under). `~` means the pane's
  // own home - this machine's for a local shell, the remote one's over SSH.
  $: activeHome = paneHome(activePane, localHome);
  $: activeCwd = activePane?.cwd ? expandHome(activePane.cwd, activeHome) : null;
  $: visibleActions = activeCwd
    ? actions.filter((a) => a.paths.some((p) => pathWithin(activeCwd!, expandHome(p, activeHome))))
    : [];
  $: activeSshOptions = activePane?.protocol === "ssh" ? (activePane.options as SshConnectOptions) : null;
  // Restarts the running-check poll only when what it would check changes -
  // not on every unrelated pane update (a title change, say).
  $: statusPollKey =
    activePane?.cwd && activeTab
      ? [activeTab.id, activePane.id, activePane.cwd, ...visibleActions.filter((a) => a.statusCommand).map((a) => a.id + a.statusCommand)].join("\n")
      : "";
  $: restartStatusPoll(statusPollKey);

  // CSS generic family keywords (monospace, ui-monospace, ...) must stay
  // unquoted — quoting one turns it into a request for an actual font
  // literally named e.g. "monospace" instead of invoking the browser's
  // built-in generic-family fallback, which is the whole point of using one.
  const CSS_GENERIC_FONT_FAMILIES = new Set([
    "monospace",
    "ui-monospace",
    "serif",
    "sans-serif",
    "system-ui",
    "cursive",
    "fantasy",
  ]);

  // Keeps a fallback chain after the chosen family — replacing --font-mono
  // with just that one name (no fallbacks) meant that if it isn't actually
  // installed, the browser silently substitutes a proportional font while
  // xterm.js still lays out cells at the fixed width it assumed for a
  // monospace font, producing visibly gapped text.
  function applyTerminalFontVars(settings: HopConfig["settings"]) {
    const family = settings.terminalFontFamily.trim();
    const primary = CSS_GENERIC_FONT_FAMILIES.has(family) ? family : `"${family.replace(/"/g, '\\"')}"`;
    document.documentElement.style.setProperty("--font-mono", `${primary}, ui-monospace, Consolas, monospace`);
    document.documentElement.style.setProperty("--font-size-terminal", `${settings.terminalFontSize}px`);
  }

  // Maps each TerminalColors field to the CSS custom property it overrides
  // — the 16 standard ANSI slots, the dedicated (non-ANSI) highlight
  // colors terminalHighlight.ts uses, and — despite this all being under
  // "TerminalColors" — a full set of the app's own UI chrome colors that
  // share the same theme (see TerminalColors's own doc comment in
  // bridge.ts for why). Only the properties an actual per-machine override
  // exists for get touched — everything else stays at tokens.css's own
  // defaults, and removeProperty() (rather than leaving a stale inline
  // value) is what makes "reset to default" in Settings actually work.
  const TERMINAL_COLOR_CSS_VARS: Record<keyof TerminalColors, string> = {
    black: "--ansi-black",
    red: "--ansi-red",
    green: "--ansi-green",
    yellow: "--ansi-yellow",
    blue: "--ansi-blue",
    magenta: "--ansi-magenta",
    cyan: "--ansi-cyan",
    white: "--ansi-white",
    brightBlack: "--ansi-bright-black",
    brightRed: "--ansi-bright-red",
    brightGreen: "--ansi-bright-green",
    brightYellow: "--ansi-bright-yellow",
    brightBlue: "--ansi-bright-blue",
    brightMagenta: "--ansi-bright-magenta",
    brightCyan: "--ansi-bright-cyan",
    brightWhite: "--ansi-bright-white",
    highlightGreen: "--highlight-green",
    highlightGet: "--highlight-get",
    highlightUrl: "--highlight-url",
    highlightIpv6: "--highlight-ipv6",
    sidebarBackground: "--surface-1",
    folderIcon: "--folder-icon-color",
    sshIndicator: "--status-connected",
    defaultIndicator: "--status-connected-default",
    windowBackground: "--surface-0",
    panelBackground: "--surface-2",
    hoverBackground: "--surface-3",
    activeBackground: "--surface-4",
    textPrimary: "--fg-primary",
    textSecondary: "--fg-secondary",
    textTertiary: "--fg-tertiary",
    textDisabled: "--fg-disabled",
    statusConnecting: "--status-connecting",
    statusDisconnected: "--status-disconnected",
    statusError: "--status-error",
  };

  function applyTerminalColorVars(colors: TerminalColors) {
    for (const key of Object.keys(TERMINAL_COLOR_CSS_VARS) as Array<keyof TerminalColors>) {
      const cssVar = TERMINAL_COLOR_CSS_VARS[key];
      const value = colors[key];
      if (value) {
        document.documentElement.style.setProperty(cssVar, value);
      } else {
        document.documentElement.style.removeProperty(cssVar);
      }
    }
  }

  onMount(async () => {
    const tilingWmQuery = invoke<boolean>("uses_tiling_wm").catch(() => false);
    try {
      config = await getConfig();
      sessions = config.sessions;
      groups = config.groups;
      actions = config.actions ?? [];
      applyTerminalFontVars(config.settings);
      applyTerminalColorVars(savedColors(config.settings));
    } catch {
      // No persisted config yet (first launch) — the rail just stays empty.
    }
    localHome = await homeDir().catch(() => null);
    tilingWm = await tilingWmQuery;
    layoutReady = true;

    // Terminal-first: land on a working shell rather than the empty state,
    // same as opening a real terminal app.
    newShellTab();

    // Just the main window - the keyboard-first layout's extra windows
    // (see windows.rs) would each offer the same update again. Skipped
    // entirely where installing would break this copy (see can_self_update).
    canSelfUpdate = await invoke<boolean>("can_self_update").catch(() => false);
    if (canSelfUpdate && getCurrentWindow().label === "main") void checkForAppUpdate();

    isWindows = (await invoke<string>("platform_name").catch(() => "unknown")) === "windows";
  });

  // Settings stores a copy of the active theme's colors, which goes stale
  // when a built-in theme's colors change in a new version. The therbbt
  // theme is fixed (not editable), so while it's active its current colors
  // are used instead of that copy.
  function savedColors(settings: HopConfig["settings"]) {
    return settings.activeThemeId === THERBBT_THEME_ID ? THERBBT_COLORS : settings.terminalColors;
  }

  function openSettingsPanel() {
    showSettingsPanel = true;
  }

  async function onSaveSettings(detail: HopConfig["settings"]) {
    showSettingsPanel = false;
    // Re-read rather than reuse this window's copy: another window (the
    // keyboard-first layout can open several) may have saved sessions or
    // groups since, and writing a stale copy back would drop them.
    const latest = await getConfig().catch(() => config);
    const next: HopConfig = latest ?? {
      schemaVersion: 3,
      groups: [],
      sessions,
      actions,
      settings: { terminalFontFamily: "JetBrains Mono", terminalFontSize: 14, terminalColors: {}, themes: [], activeThemeId: null },
    };
    next.settings = detail;
    await saveConfig(next);
    config = next;
    applyTerminalFontVars(next.settings);
    applyTerminalColorVars(next.settings.terminalColors);
    // Pushes the new font/colors into every already-open terminal too, not
    // just ones opened from here on.
    terminalAppearanceVersion.update((n) => n + 1);
  }

  // The nearest ancestor folder's slug for a pane's saved session, walking
  // up past any unslugged folder in between (a session directly inside an
  // unslugged subfolder of a slugged parent still shows the parent's
  // slug) — see TabStrip.svelte, which appends it after a tab's title.
  // `null` for a pane with no saved session (a plain shell tab) or one
  // whose folder chain never hits a slug. `sessions`/`groups` are taken as
  // parameters, not closed over, specifically so the call site below stays
  // a plain reactive template expression Svelte can actually see the
  // dependency on — a closure here would read the same live values, but
  // Svelte's dependency tracking only looks at what's syntactically
  // referenced in the expression itself, not what a called function
  // happens to close over, so setting a folder's slug (which only
  // reassigns `groups`) would never be noticed as a reason to recompute
  // this, and the tab strip would just silently keep showing stale slugs.
  function folderSlugForPane(pane: PaneState | undefined, sessions: SavedSession[], groups: Group[]): string | null {
    if (!pane?.savedSessionId) return null;
    const session = sessions.find((s) => s.id === pane.savedSessionId);
    let groupId = session?.groupId ?? null;
    while (groupId) {
      const group = groups.find((g) => g.id === groupId);
      if (!group) return null;
      if (group.slug) return group.slug;
      groupId = group.parentId ?? null;
    }
    return null;
  }

  /** A pane's home directory, for `~` in action paths. Over SSH it's the
   * usual spot for the user, since Hop can't ask the server. */
  function paneHome(pane: PaneState | null, localHome: string | null): string | null {
    if (pane?.protocol === "ssh") {
      const user = (pane.options as SshConnectOptions).username;
      return user === "root" ? "/root" : `/home/${user}`;
    }
    return localHome;
  }

  function createPane(protocol: Protocol, title: string, options: SessionOptions, savedSessionId?: string, shellNumber?: number): string {
    const id = crypto.randomUUID();
    panes = { ...panes, [id]: { id, protocol, title, state: "connecting", options, savedSessionId, shellNumber } };
    return id;
  }

  function newShellTab() {
    const shellNumber = nextAvailableNumber(usedShellNumbers(panes));
    const title = `Terminal ${shellNumber}`;
    const paneId = createPane("shell", title, undefined, undefined, shellNumber);
    const tabId = crypto.randomUUID();
    tabs = [...tabs, { id: tabId, title, layout: { type: "leaf", paneId }, activePaneId: paneId }];
    activeTabId = tabId;
  }

  function openTab(protocol: Protocol, title: string, options: SessionOptions, savedSessionId?: string) {
    const paneId = createPane(protocol, title, options, savedSessionId);
    const tabId = crypto.randomUUID();
    tabs = [...tabs, { id: tabId, title, layout: { type: "leaf", paneId }, activePaneId: paneId }];
    activeTabId = tabId;
  }

  /** Splits the active tab's active pane, opening a fresh local shell in
   * the new half — matches hitting "+" for a new tab, just landing beside
   * the current pane instead of in a new tab. */
  function splitActivePane(direction: SplitDirection) {
    if (!activeTab) return;
    const shellNumber = nextAvailableNumber(usedShellNumbers(panes));
    const title = `Terminal ${shellNumber}`;
    const newPaneId = createPane("shell", title, undefined, undefined, shellNumber);
    const newLayout = insertSplit(activeTab.layout, activeTab.activePaneId, direction, newPaneId, crypto.randomUUID());
    const tabId = activeTab.id;
    tabs = tabs.map((t) => (t.id === tabId ? { ...t, layout: newLayout, activePaneId: newPaneId } : t));
  }

  function focusPane(tabId: string, paneId: string) {
    tabs = tabs.map((t) => (t.id === tabId ? { ...t, activePaneId: paneId } : t));
  }

  function resizeSplit(tabId: string, splitId: string, sizes: number[]) {
    tabs = tabs.map((t) => (t.id === tabId ? { ...t, layout: updateSplitSizes(t.layout, splitId, sizes) } : t));
  }

  /** Closing a tab's last remaining pane closes the tab itself — same
   * fallback-active-tab selection as the plain tab-strip close always had. */
  function closeTab(id: string) {
    const idx = tabs.findIndex((t) => t.id === id);
    if (idx === -1) return;

    const ids = collectPaneIds(tabs[idx].layout);
    const restPanes = { ...panes };
    for (const paneId of ids) delete restPanes[paneId];
    panes = restPanes;

    tabs = tabs.filter((t) => t.id !== id);
    if (activeTabId === id) {
      const fallback = tabs[idx] ?? tabs[idx - 1] ?? tabs[0];
      activeTabId = fallback ? fallback.id : null;
    }
  }

  function closePane(tabId: string, paneId: string) {
    const tab = tabs.find((t) => t.id === tabId);
    if (!tab) return;

    const remainingIds = collectPaneIds(tab.layout).filter((id) => id !== paneId);
    if (remainingIds.length === 0) {
      closeTab(tabId);
      return;
    }

    const newLayout = removePane(tab.layout, paneId);
    if (!newLayout) return; // unreachable given the remainingIds check above
    const newActivePaneId = tab.activePaneId === paneId ? remainingIds[remainingIds.length - 1] : tab.activePaneId;
    tabs = tabs.map((t) => (t.id === tabId ? { ...t, layout: newLayout, activePaneId: newActivePaneId } : t));

    const restPanes = { ...panes };
    delete restPanes[paneId];
    panes = restPanes;
  }

  async function onSshConnect(detail: { options: SshConnectOptions; save: SaveSessionInput | null }) {
    showSshDialog = false;
    editingSshSession = null;
    const { options, save } = detail;
    openTab("ssh", `${options.username}@${options.host}`, options);

    if (save) {
      const result = await saveSession(save);
      sessions = result.sessions;
    }
  }

  async function onSerialConnect(detail: { options: SerialConnectOptions; save: SaveSessionInput | null }) {
    showSerialDialog = false;
    editingSerialSession = null;
    const { options, save } = detail;
    openTab("serial", options.portName, options);

    if (save) {
      const result = await saveSession(save);
      sessions = result.sessions;
    }
  }

  /** From a connect dialog's standalone "Save" button — persists the
   * session without opening a tab or connecting to it at all. */
  async function onSaveSessionOnly(input: SaveSessionInput) {
    showSshDialog = false;
    showSerialDialog = false;
    showShellPresetDialog = false;
    showNewSessionDialog = false;
    editingSshSession = null;
    editingSerialSession = null;
    editingShellSession = null;
    const result = await saveSession(input);
    sessions = result.sessions;
  }

  async function onNewSessionConnect(detail: { protocol: Protocol; title: string; options: SessionOptions; save: SaveSessionInput | null }) {
    showNewSessionDialog = false;
    const { protocol, title, options, save } = detail;
    openTab(protocol, title, options, save?.id ?? undefined);

    if (save) {
      const result = await saveSession(save);
      sessions = result.sessions;
    }
  }

  function onEditSession(session: SavedSession) {
    if (session.protocol === "ssh") {
      editingSshSession = session;
      showSshDialog = true;
    } else if (session.protocol === "serial") {
      editingSerialSession = session;
      showSerialDialog = true;
    } else if (session.protocol === "shell") {
      editingShellSession = session;
      showShellPresetDialog = true;
    }
  }

  async function onShellPresetConnect(detail: { options: ShellConnectOptions; save: SaveSessionInput | null }) {
    showShellPresetDialog = false;
    editingShellSession = null;
    const { options, save } = detail;
    const title = save?.name ?? options.shellCommand ?? "Terminal";
    // save.id is generated client-side by ShellConnectDialog, so it's known
    // here immediately rather than only after the save round-trip resolves
    // — opening the tab doesn't need to wait on that.
    openTab("shell", title, options, save?.id ?? undefined);

    if (save) {
      const result = await saveSession(save);
      sessions = result.sessions;
    }
  }

  function statusKey(paneId: string, cwd: string, actionId: string): string {
    return `${paneId}\n${cwd}\n${actionId}`;
  }

  /** What the action's running check last said for the focused pane, or
   * null when it has no check. */
  function actionStatus(action: FolderAction, statuses: Record<string, ActionStatus>): ActionStatus | null {
    if (!action.statusCommand) return null;
    if (!activePane?.cwd) return "unknown";
    return statuses[statusKey(activePane.id, activePane.cwd, action.id)] ?? "unknown";
  }

  /** Whether a click should stop rather than start: only once the check has
   * actually said running, and only if there's a stop command to run. */
  function actionStops(action: FolderAction, statuses: Record<string, ActionStatus>): boolean {
    return !!action.stopCommand && actionStatus(action, statuses) === "running";
  }

  /** Runs the visible actions' running checks for the focused pane now,
   * then every few seconds while it stays in the same directory. */
  function restartStatusPoll(key: string) {
    clearInterval(statusPollTimer);
    statusRecheckTimers.forEach(clearTimeout);
    statusRecheckTimers = [];
    if (!key) return;
    checkActionStatuses();
    statusPollTimer = setInterval(() => {
      // No one's looking - nothing to keep fresh.
      if (!document.hidden) checkActionStatuses();
    }, STATUS_POLL_MS);
  }

  function checkActionStatuses() {
    if (!activeTab || !activePane?.cwd) return;
    const tabId = activeTab.id;
    const paneId = activePane.id;
    const cwd = activePane.cwd;
    for (const action of visibleActions) {
      if (action.statusCommand) void checkActionStatus(tabId, paneId, cwd, action.id, action.statusCommand);
    }
  }

  async function checkActionStatus(tabId: string, paneId: string, cwd: string, actionId: string, command: string) {
    const key = statusKey(paneId, cwd, actionId);
    // A slow check (a busy server, say) shouldn't pile up repeats behind it.
    if (statusChecksInFlight.has(key)) return;
    const sessionId = paneGridRefs[tabId]?.paneSessionId(paneId);
    let status: ActionStatus = "unknown";
    if (sessionId) {
      statusChecksInFlight.add(key);
      try {
        status = (await runStatusCheck(sessionId, command, cwd)) === 0 ? "running" : "stopped";
      } catch {
        // Timed out, disconnected, or a shell that can't run commands on
        // the side (see hop-shell's command_runner).
      } finally {
        statusChecksInFlight.delete(key);
      }
    }
    actionStatuses = { ...actionStatuses, [key]: status };
  }

  /** Types the action's command plus Enter into the active pane - or its
   * stop command, while its check says it's running - then hands focus
   * back to it so its output can be interacted with right away. */
  function runAction(action: FolderAction) {
    if (!activeTab) return;
    const command = actionStops(action, actionStatuses) ? action.stopCommand! : action.command;
    // A brief flash on the button, so a click visibly did something even
    // when the command's output lands somewhere off screen.
    ranActionId = action.id;
    clearTimeout(ranActionTimer);
    ranActionTimer = setTimeout(() => (ranActionId = null), 450);
    const grid = paneGridRefs[activeTab.id];
    grid?.sendToPane(activeTab.activePaneId, command + "\r");
    grid?.focusPane(activeTab.activePaneId);
    // Starting or stopping takes a moment; look again soon rather than
    // waiting out the poll, so the button flips about when it's done.
    if (action.statusCommand) {
      for (const delay of STATUS_RECHECK_MS) statusRecheckTimers.push(setTimeout(checkActionStatuses, delay));
    }
  }

  function openActionDialog(action: FolderAction | null) {
    editingAction = action;
    showActionDialog = true;
  }

  async function onSaveAction(input: SaveActionInput) {
    showActionDialog = false;
    editingAction = null;
    const result = await saveAction(input);
    actions = result.actions;
  }

  async function onDeleteAction(action: FolderAction) {
    showActionDialog = false;
    editingAction = null;
    const result = await deleteAction(action.id);
    actions = result.actions;
  }

  async function onCreateFolder(name: string) {
    const result = await saveGroup({ name });
    groups = result.groups;
  }

  async function onRenameFolder(id: string, name: string) {
    const existing = groups.find((g) => g.id === id);
    const result = await saveGroup({ id, name, parentId: existing?.parentId ?? null });
    groups = result.groups;
  }

  async function onDeleteFolder(group: Group) {
    const result = await deleteGroup(group.id);
    groups = result.groups;
    sessions = result.sessions;
  }

  async function onToggleFolder(group: Group) {
    const collapsed = !group.collapsed;
    groups = groups.map((g) => (g.id === group.id ? { ...g, collapsed } : g));
    await setGroupCollapsed(group.id, collapsed);
  }

  async function onSetFolderSlug(id: string, slug: string | null) {
    groups = groups.map((g) => (g.id === id ? { ...g, slug } : g));
    await setGroupSlug(id, slug);
  }

  async function onReorderSession(detail: { id: string; groupId: string | null; sortOrder: number }) {
    const result = await reorderSession(detail.id, detail.groupId, detail.sortOrder);
    sessions = result.sessions;
  }

  async function onReorderGroup(detail: { id: string; parentId: string | null; sortOrder: number }) {
    const result = await reorderGroup(detail.id, detail.parentId, detail.sortOrder);
    groups = result.groups;
  }

  async function connectToSavedSession(session: SavedSession) {
    const secret = await resolveSessionSecret(session.id).catch(() => null);

    if (session.protocol === "ssh") {
      const auth: SshConnectOptions["auth"] =
        session.auth.type === "privateKey"
          ? { type: "privateKey", path: session.auth.path ?? "", passphrase: secret }
          : { type: "password", password: secret ?? "" };
      const options: SshConnectOptions = {
        host: session.address,
        port: session.port ?? undefined,
        username: session.username ?? "",
        auth,
      };
      openTab("ssh", session.name, options, session.id);
    } else if (session.protocol === "serial") {
      const options: SerialConnectOptions = { portName: session.address, baudRate: session.baudRate ?? undefined };
      openTab("serial", session.name, options, session.id);
    } else if (session.protocol === "shell") {
      const options: ShellConnectOptions = {
        shellCommand: session.shellCommand ?? null,
        shellArgs: session.shellArgs ?? null,
        workingDir: session.workingDir ?? null,
      };
      openTab("shell", session.name, options, session.id);
    } else if (session.protocol === "rdp") {
      const options: RdpConnectOptions = {
        host: session.address,
        port: session.port ?? undefined,
        username: session.username ?? "",
        password: secret ?? "",
      };
      openTab("rdp", session.name, options, session.id);
    }
  }

  async function onDeleteSession(session: SavedSession) {
    const config = await deleteSession(session.id);
    sessions = config.sessions;
  }

  function onSaveTabAsSession(tabId: string) {
    const tab = tabs.find((t) => t.id === tabId);
    const pane = tab ? panes[tab.activePaneId] : null;
    if (!pane) return;
    saveAsPane = pane;
    saveAsSuggestedName = tab?.title ?? "";
    showSaveAsDialog = true;
  }

  /** Builds a SaveSessionInput from a live pane's own connect options —
   * `null` for protocols with nothing sensible to save (echo, telnet).
   * Unlike the connect dialogs' own save paths, this reads a credential (if
   * any) straight out of the pane's in-memory options rather than needing
   * it retyped, since that's exactly what was used to establish the
   * connection in the first place. */
  function buildSaveInputFromPane(pane: PaneState, name: string, groupId: string | null): SaveSessionInput | null {
    if (pane.protocol === "ssh") {
      const options = pane.options as SshConnectOptions;
      return { name, groupId, protocol: "ssh", address: options.host, port: options.port, username: options.username, auth: options.auth };
    }
    if (pane.protocol === "rdp") {
      const options = pane.options as RdpConnectOptions;
      return {
        name,
        groupId,
        protocol: "rdp",
        address: options.host,
        port: options.port,
        username: options.username,
        auth: { type: "password", password: options.password },
      };
    }
    if (pane.protocol === "serial") {
      const options = pane.options as SerialConnectOptions;
      return { name, groupId, protocol: "serial", address: options.portName, baudRate: options.baudRate, auth: { type: "none" } };
    }
    if (pane.protocol === "shell") {
      const options = (pane.options as ShellConnectOptions | undefined) ?? {};
      const isWsl = options.shellCommand === "wsl.exe" && options.shellArgs?.[0] === "-d" && options.shellArgs[1];
      return {
        id: crypto.randomUUID(),
        name,
        groupId,
        protocol: "shell",
        address: isWsl ? `${options.shellArgs![1]} (WSL)` : (options.shellCommand ?? "$SHELL"),
        auth: { type: "none" },
        shellCommand: options.shellCommand ?? null,
        shellArgs: options.shellArgs ?? null,
        workingDir: options.workingDir ?? null,
      };
    }
    return null;
  }

  async function onSaveAsSubmit(detail: { name: string; groupId: string | null }) {
    showSaveAsDialog = false;
    const pane = saveAsPane;
    saveAsPane = null;
    if (!pane) return;
    const input = buildSaveInputFromPane(pane, detail.name, detail.groupId);
    if (!input) return;
    const result = await saveSession(input);
    sessions = result.sessions;
  }

  function selectTab(id: string) {
    activeTabId = id;
  }

  function onPaneState(paneId: string, state: SessionState) {
    const pane = panes[paneId];
    if (!pane) return;
    panes = { ...panes, [paneId]: { ...pane, state } };
  }

  function onPaneTitle(paneId: string, title: string) {
    // A manual rename wins permanently over whatever the session reports.
    const pane = panes[paneId];
    if (!pane || pane.renamed) return;
    panes = { ...panes, [paneId]: { ...pane, title } };
  }

  function onPaneCwd(paneId: string, cwd: string) {
    const pane = panes[paneId];
    if (!pane || pane.cwd === cwd) return;
    panes = { ...panes, [paneId]: { ...pane, cwd } };
  }

  function onPaneForeground(paneId: string, foreground: string) {
    const pane = panes[paneId];
    if (!pane || pane.foreground === foreground) return;
    panes = { ...panes, [paneId]: { ...pane, foreground } };
  }

  function onRename(id: string, title: string) {
    const trimmed = title.trim();
    if (!trimmed) return;
    // Leaving the edit box without changing anything isn't a rename - it
    // would otherwise pin a temporary "claude" to the tab for good.
    const tab = tabs.find((t) => t.id === id);
    if (tab && trimmed === displayTitle(tab, panes[tab.activePaneId])) return;
    tabs = tabs.map((t) => (t.id === id ? { ...t, title: trimmed, renamed: true } : t));
  }

  // Never auto-closes the pane/tab, whether the session never got past
  // "connecting" (bad host, wrong credentials, unreachable server) or it
  // connected fine and later dropped (network blip, remote reset) — either
  // way, closing it here would hide the error Terminal.svelte just wrote
  // into the pane before there's any chance to read it, and would remove
  // the tab the user needs to right-click "Reconnect" on (see reconnectTab
  // below). The user closes it manually when they're done with it, same as
  // any other tab.
  function onPaneClosed(paneId: string) {
    const pane = panes[paneId];
    if (!pane) return;
    panes = { ...panes, [paneId]: { ...pane, state: "disconnected", foreground: undefined } };
  }

  /** Tab strip's right-click "Reconnect", offered only while a tab's active
   * pane shows "disconnected" (see TabStrip.svelte). Delegates to that
   * pane's live Terminal/RdpView instance, which reconnects in place —
   * same terminal/canvas, fresh session — rather than opening a new tab. */
  function reconnectTab(tabId: string) {
    const tab = tabs.find((t) => t.id === tabId);
    if (!tab) return;
    paneGridRefs[tabId]?.reconnectPane(tab.activePaneId);
  }

  function toggleSftpPanel() {
    showSftpPanel = !showSftpPanel;
  }

  // --- Keyboard: shortcuts and the command palette --------------------------

  $: modalOpen =
    showSshDialog ||
    showSerialDialog ||
    showShellPresetDialog ||
    showNewSessionDialog ||
    showSaveAsDialog ||
    showSettingsPanel ||
    showShortcutsPanel ||
    showActionDialog ||
    updateDetailsOpen;

  function handleKeydown(event: KeyboardEvent) {
    const match = matchShortcut(event);
    if (!match) return;
    // The palette's own input handles keys while it's open; only its
    // toggle passes through. Dialogs keep the keyboard to themselves too.
    if (paletteStep) {
      if (match.id === "palette") {
        event.preventDefault();
        void closePalette();
      }
      return;
    }
    if (modalOpen) return;
    // No sidebar to toggle in the keyboard-first layout.
    if (keyboardUi && match.id === "toggleSidebar") return;
    event.preventDefault();
    const next = shortcutAction(match.id, match.tabIndex);
    if (next) paletteStep = next;
  }

  /** Runs a shortcut's action - from its hotkey or its palette entry. Some
   * actions need more input first (a name, a confirmation) and return the
   * palette step that asks for it. */
  function shortcutAction(id: ShortcutId, tabIndex = 0): PaletteStep | void {
    switch (id) {
      case "palette":
        return rootPaletteStep();
      case "newShell":
        newShellTab();
        return;
      case "newSession":
        openNewSessionDialog("ssh");
        return;
      case "sessions":
        return sessionsPaletteStep();
      case "closePane":
        if (activeTab) closePane(activeTab.id, activeTab.activePaneId);
        return;
      case "splitRow":
        splitActivePane("row");
        return;
      case "splitColumn":
        splitActivePane("column");
        return;
      case "nextTab":
        cycleTab(1);
        return;
      case "prevTab":
        cycleTab(-1);
        return;
      case "goToTab":
        if (tabs[tabIndex]) selectTab(tabs[tabIndex].id);
        return;
      case "nextPane":
        cyclePane(1);
        return;
      case "prevPane":
        cyclePane(-1);
        return;
      case "renameTab":
        return activeTab ? renameTabStep(activeTab) : undefined;
      case "reconnect":
        // Same rule as the tab menu's Reconnect: only once the session has
        // dropped, never racing a live or still-connecting one.
        if (activeTab && activePane?.state === "disconnected") reconnectTab(activeTab.id);
        return;
      case "saveAsSession":
        if (activeTab) onSaveTabAsSession(activeTab.id);
        return;
      case "files":
        if (activePane?.protocol === "ssh") toggleSftpPanel();
        return;
      case "toggleSidebar":
        if (!keyboardUi) toggleSidebar();
        return;
      case "settings":
        openSettingsPanel();
        return;
      case "shortcuts":
        showShortcutsPanel = true;
        return;
    }
  }

  async function closePalette() {
    paletteStep = null;
    await tick();
    if (activeTab) paneGridRefs[activeTab.id]?.focusPane(activeTab.activePaneId);
  }

  function cycleTab(delta: number) {
    if (tabs.length < 2) return;
    const index = tabs.findIndex((t) => t.id === activeTabId);
    selectTab(tabs[(index + delta + tabs.length) % tabs.length].id);
  }

  function cyclePane(delta: number) {
    if (!activeTab) return;
    const ids = collectPaneIds(activeTab.layout);
    if (ids.length < 2) return;
    const index = ids.indexOf(activeTab.activePaneId);
    focusPane(activeTab.id, ids[(index + delta + ids.length) % ids.length]);
  }

  function openNewSessionDialog(type: typeof newSessionInitialType) {
    newSessionInitialType = type;
    showNewSessionDialog = true;
  }

  function folderPath(groupId: string | null | undefined): string {
    const names: string[] = [];
    let id = groupId ?? null;
    while (id && names.length < 32) {
      const group = groups.find((g) => g.id === id);
      if (!group) break;
      names.unshift(group.name);
      id = group.parentId ?? null;
    }
    return names.join("/");
  }

  // How a session's folder reads in palette details: the folder's slug
  // (the nearest one up the chain, as on tabs) when it has one, since
  // that's the short tag the user picked for it; its path otherwise.
  function sessionFolderLabel(groupId: string | null | undefined): string {
    let id = groupId ?? null;
    while (id) {
      const group = groups.find((g) => g.id === id);
      if (!group) break;
      if (group.slug) return `[${group.slug}]`;
      id = group.parentId ?? null;
    }
    return folderPath(groupId);
  }

  function rootPaletteStep(): PaletteStep {
    const tabItems: PaletteItem[] = tabs.map((tab, i) => ({
      id: `tab:${tab.id}`,
      label: displayTitle(tab, panes[tab.activePaneId]),
      detail: tab.id === activeTabId ? "current tab" : "open tab",
      hint: i < 9 ? `Ctrl+Shift+${i + 1}` : undefined,
      run: () => selectTab(tab.id),
    }));
    const sessionItems: PaletteItem[] = sessions.map((session) => ({
      id: `session:${session.id}`,
      label: session.name,
      detail: sessionDetail(session),
      run: () => void connectToSavedSession(session),
    }));
    return {
      kind: "list",
      placeholder: "Jump to a tab or session, or type a command…",
      items: [...tabItems, ...sessionItems, ...paletteActions().map((item) => ({ ...item, searchOnly: true }))],
    };
  }

  function sessionDetail(session: SavedSession): string {
    return [session.protocol, sessionFolderLabel(session.groupId), openSessionTabs[session.id] && "open"].filter(Boolean).join(" · ");
  }

  /** Every saved session, open ones first. Picking an open one jumps to
   * its tab rather than connecting again - the main palette still does
   * that. */
  function sessionsPaletteStep(): PaletteStep {
    const ordered = [...sessions].sort((a, b) => Number(!!openSessionTabs[b.id]) - Number(!!openSessionTabs[a.id]));
    return {
      kind: "list",
      placeholder: sessions.length ? "Saved sessions…" : "No saved sessions yet (Ctrl+Shift+N to add one)",
      items: ordered.map((session) => {
        const tabId = openSessionTabs[session.id];
        const tabIndex = tabId ? tabs.findIndex((t) => t.id === tabId) : -1;
        return {
          id: `sessions:${session.id}`,
          label: session.name,
          detail: sessionDetail(session),
          hint: tabIndex >= 0 && tabIndex < 9 ? `Ctrl+Shift+${tabIndex + 1}` : undefined,
          run: () => (tabId ? selectTab(tabId) : void connectToSavedSession(session)),
        };
      }),
    };
  }

  function paletteActions(): PaletteItem[] {
    const shortcutItems: PaletteItem[] = SHORTCUTS.filter(
      (s) => s.id !== "palette" && s.id !== "goToTab" && !(keyboardUi && s.id === "toggleSidebar"),
    ).map((s) => ({ id: `action:${s.id}`, label: s.label, hint: s.keys, run: () => shortcutAction(s.id) }));
    const action = (id: string, label: string, run: PaletteItem["run"]): PaletteItem => ({ id: `action:${id}`, label, run });
    return [
      ...shortcutItems,
      action("newSsh", "New SSH session…", () => openNewSessionDialog("ssh")),
      action("newRdp", "New RDP session…", () => openNewSessionDialog("rdp")),
      action("newSerial", "New serial session…", () => openNewSessionDialog("serial")),
      action("newShellPreset", "New local shell preset…", () => openNewSessionDialog("shell")),
      // RDP sessions have no edit dialog (see onEditSession).
      action("editSession", "Edit session…", () =>
        pickSession("Edit which session?", (s) => s.protocol !== "rdp", (s) => onEditSession(s)),
      ),
      action("moveSession", "Move session to folder…", () =>
        pickSession("Move which session?", () => true, (s) =>
          pickFolder(`Move "${s.name}" to…`, true, (groupId) => void moveSessionToFolder(s, groupId)),
        ),
      ),
      action("deleteSession", "Delete session…", () =>
        pickSession("Delete which session?", () => true, (s) => confirmStep(`Delete "${s.name}"`, () => void onDeleteSession(s))),
      ),
      action("newFolder", "New folder…", () => ({
        kind: "input",
        placeholder: "New folder name",
        onSubmit: (name) => {
          if (name.trim()) void onCreateFolder(name.trim());
        },
      })),
      action("renameFolder", "Rename folder…", () =>
        pickFolder("Rename which folder?", false, (groupId) => {
          const group = groups.find((g) => g.id === groupId)!;
          return {
            kind: "input",
            placeholder: "New folder name",
            initial: group.name,
            onSubmit: (name) => {
              if (name.trim()) void onRenameFolder(group.id, name.trim());
            },
          };
        }),
      ),
      action("folderSlug", "Set folder slug…", () =>
        pickFolder("Set the slug of which folder?", false, (groupId) => {
          const group = groups.find((g) => g.id === groupId)!;
          return {
            kind: "input",
            placeholder: "Slug shown after tab titles, e.g. PROD (empty to remove)",
            initial: group.slug ?? "",
            onSubmit: (slug) => void onSetFolderSlug(group.id, slug.trim() || null),
          };
        }),
      ),
      action("runAction", "Run folder action…", () => ({
        kind: "list",
        placeholder: visibleActions.length ? "Run which action?" : "No actions for this directory",
        items: visibleActions.map((a) => ({ id: `run:${a.id}`, label: a.name, detail: a.command, run: () => runAction(a) })),
      })),
      action("newAction", "New folder action…", () => openActionDialog(null)),
      action("editAction", "Edit folder action…", () => pickAction("Edit which action?", (a) => openActionDialog(a))),
      action("deleteAction", "Delete folder action…", () =>
        pickAction("Delete which action?", (a) => confirmStep(`Delete action "${a.name}"`, () => void onDeleteAction(a))),
      ),
      action("deleteFolder", "Delete folder…", () =>
        pickFolder("Delete which folder?", false, (groupId) => {
          const group = groups.find((g) => g.id === groupId)!;
          return confirmStep(`Delete folder "${group.name}" (its sessions move to the top level)`, () => void onDeleteFolder(group));
        }),
      ),
    ];
  }

  function pickSession(
    placeholder: string,
    include: (s: SavedSession) => boolean,
    onPick: (s: SavedSession) => PaletteStep | void,
  ): PaletteStep {
    return {
      kind: "list",
      placeholder,
      items: sessions.filter(include).map((s) => ({
        id: `pick:${s.id}`,
        label: s.name,
        detail: [s.protocol, sessionFolderLabel(s.groupId)].filter(Boolean).join(" · "),
        run: () => onPick(s),
      })),
    };
  }

  function pickAction(placeholder: string, onPick: (a: FolderAction) => PaletteStep | void): PaletteStep {
    return {
      kind: "list",
      placeholder: actions.length ? placeholder : "No folder actions yet",
      items: actions.map((a) => ({
        id: `pickAction:${a.id}`,
        label: a.name,
        detail: [a.command, a.paths.join(", ")].join(" · "),
        run: () => onPick(a),
      })),
    };
  }

  function pickFolder(placeholder: string, includeTopLevel: boolean, onPick: (groupId: string | null) => PaletteStep | void): PaletteStep {
    const folders: PaletteItem[] = groups.map((g) => ({
      id: `folder:${g.id}`,
      label: folderPath(g.id),
      detail: g.slug ? `[${g.slug}]` : undefined,
      run: () => onPick(g.id),
    }));
    const topLevel: PaletteItem = { id: "folder:none", label: "(Top level, no folder)", run: () => onPick(null) };
    return { kind: "list", placeholder, items: includeTopLevel ? [topLevel, ...folders] : folders };
  }

  function confirmStep(label: string, onConfirm: () => void): PaletteStep {
    return {
      kind: "list",
      placeholder: "Are you sure?",
      items: [
        { id: "confirm:yes", label, run: onConfirm },
        { id: "confirm:no", label: "Cancel", run: () => {} },
      ],
    };
  }

  function renameTabStep(tab: Tab): PaletteStep {
    return { kind: "input", placeholder: "Tab name", initial: displayTitle(tab, panes[tab.activePaneId]), onSubmit: (title) => onRename(tab.id, title) };
  }

  /** Appends the session after the target folder's last one. */
  async function moveSessionToFolder(session: SavedSession, groupId: string | null) {
    const siblings = sessions.filter((s) => (s.groupId ?? null) === groupId && s.id !== session.id);
    const sortOrder = siblings.length ? Math.max(...siblings.map((s) => s.sortOrder)) + 1 : 0;
    await onReorderSession({ id: session.id, groupId, sortOrder });
  }
</script>

<svelte:window on:keydown={handleKeydown} />

<div class="app-shell" class:squared={windowSquared} class:keyboard={keyboardUi} style:visibility={layoutReady ? null : "hidden"}>
  <ResizeHandles squared={windowSquared} />
  <TitleBar
    hidden={keyboardUi}
    splitDisabled={!activeTab}
    sidebarHidden={!sidebarVisible}
    bind:squared={titleBarSquared}
    on:toggleSidebar={toggleSidebar}
    on:splitRow={() => splitActivePane("row")}
    on:splitColumn={() => splitActivePane("column")}
    on:showShortcuts={() => (showShortcutsPanel = true)}
    on:showSettings={openSettingsPanel}
  />
  {#if keyboardUi}
    {#if tabs.length > 1}
      <SlimTabs
        tabs={tabSummaries}
        activeId={activeTabId}
        on:select={(e) => selectTab(e.detail.id)}
        on:close={(e) => closeTab(e.detail.id)}
        on:saveAs={(e) => onSaveTabAsSession(e.detail.id)}
        on:reconnect={(e) => reconnectTab(e.detail.id)}
        on:openContextMenu={(e) => (contextMenu = e.detail)}
      />
    {/if}
  {:else}
    <div class="action-bar">
      {#if sidebarVisible}
        <div class="action-bar-sidebar" style="width: {sidebarWidth}px; min-width: {sidebarWidth}px">
          <NewSessionButton
            on:open={() => {
              newSessionInitialType = "ssh";
              showNewSessionDialog = true;
            }}
          />
        </div>
      {/if}
      <div class="action-bar-main">
        <TabStrip
          tabs={tabSummaries}
          activeId={activeTabId}
          on:select={(e) => selectTab(e.detail.id)}
          on:close={(e) => closeTab(e.detail.id)}
          on:rename={(e) => onRename(e.detail.id, e.detail.title)}
          on:saveAs={(e) => onSaveTabAsSession(e.detail.id)}
          on:reconnect={(e) => reconnectTab(e.detail.id)}
          on:openContextMenu={(e) => (contextMenu = e.detail)}
        />
        {#if activePane?.protocol === "ssh"}
          <button class="files-btn" class:active={showSftpPanel} on:click={toggleSftpPanel}>Files</button>
        {/if}
      </div>
    </div>
  {/if}
  <div class="body">
    {#if sidebarVisible && !keyboardUi}
      <SessionTree
        {sessions}
        {groups}
        width={sidebarWidth}
        on:connect={(e) => connectToSavedSession(e.detail)}
        on:deleteSession={(e) => onDeleteSession(e.detail)}
        on:editSession={(e) => onEditSession(e.detail)}
        on:createFolder={(e) => onCreateFolder(e.detail.name)}
        on:renameFolder={(e) => onRenameFolder(e.detail.id, e.detail.name)}
        on:setFolderSlug={(e) => onSetFolderSlug(e.detail.id, e.detail.slug)}
        on:deleteFolder={(e) => onDeleteFolder(e.detail)}
        on:toggleFolder={(e) => onToggleFolder(e.detail)}
        on:reorderSession={(e) => onReorderSession(e.detail)}
        on:reorderGroup={(e) => onReorderGroup(e.detail)}
        on:openContextMenu={(e) => (contextMenu = e.detail)}
      />
      <SidebarResizer bind:width={sidebarWidth} />
    {/if}
    <div class="main">
      <div class="session-area">
        {#if keyboardUi && !tilingWm}
          <!-- No title bar in the keyboard-first layout, so off a tiling
               compositor (e.g. Windows) the empty padding above the shell
               drags the window instead - invisible, nothing to click. -->
          <div class="drag-strip" data-tauri-drag-region></div>
        {/if}
        {#each tabs as tab (tab.id)}
          <div class="tab-panes" class:hidden={tab.id !== activeTabId}>
            <PaneGrid
              bind:this={paneGridRefs[tab.id]}
              node={tab.layout}
              {panes}
              activePaneId={tab.activePaneId}
              active={tab.id === activeTabId}
              showHeader={collectPaneIds(tab.layout).length > 1}
              keyboard={keyboardUi}
              onFocusPane={(paneId) => focusPane(tab.id, paneId)}
              onClosePane={(paneId) => closePane(tab.id, paneId)}
              onResizeSplit={(splitId, sizes) => resizeSplit(tab.id, splitId, sizes)}
              {onPaneState}
              {onPaneTitle}
              {onPaneCwd}
              {onPaneForeground}
              {onPaneClosed}
            />
          </div>
        {/each}
        {#if tabs.length === 0}
          <EmptyMainArea
            keyboard={keyboardUi}
            on:newShell={() => {
              newSessionInitialType = "shell";
              showNewSessionDialog = true;
            }}
            on:newSsh={() => {
              newSessionInitialType = "ssh";
              showNewSessionDialog = true;
            }}
            on:newSerial={() => {
              newSessionInitialType = "serial";
              showNewSessionDialog = true;
            }}
            on:newRdp={() => {
              newSessionInitialType = "rdp";
              showNewSessionDialog = true;
            }}
          />
        {/if}
      </div>
    </div>
  </div>
  {#if keyboardUi}
    <!-- Keyboard-first layout's status line: the folder actions for the
         focused terminal's directory, and where you are among the tabs. -->
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div class="status-line" on:contextmenu|preventDefault>
      {#if visibleActions.length}
        <span class="status-actions">
          {#each visibleActions as action (action.id)}
            {@const status = actionStatus(action, actionStatuses)}
            {@const stops = actionStops(action, actionStatuses)}
            <button
              class="status-action"
              class:ran={action.id === ranActionId}
              tabindex="-1"
              title="{stops ? action.stopCommand : action.command}{status ? ` (${status})` : ''} - right-click to edit"
              on:mousedown|preventDefault={(e) => e.button === 0 && runAction(action)}
              on:contextmenu|preventDefault={() => openActionDialog(action)}
            >
              {#if stops}
                <svg class="status-action-icon" viewBox="0 0 8 8" aria-hidden="true"><rect x="1.5" y="1.5" width="5" height="5" /></svg>
              {:else}
                <svg class="status-action-icon" viewBox="0 0 8 8" aria-hidden="true"><path d="M1.5 1 L6.5 4 L1.5 7 Z" /></svg>
              {/if}
              <span>{stops ? (action.stopName ?? "stop") : action.name}</span>
              {#if status}
                <span class="status-action-dot" data-status={status}></span>
              {/if}
            </button>
          {/each}
        </span>
      {/if}
      {#if tabs.length > 1}
        <span class="status-summary">{tabs.findIndex((t) => t.id === activeTabId) + 1}/{tabs.length}</span>
      {/if}
    </div>
  {/if}

  {#if showSshDialog}
    <SshConnectDialog
      editSession={editingSshSession}
      {groups}
      on:connect={(e) => onSshConnect(e.detail)}
      on:save={(e) => onSaveSessionOnly(e.detail)}
      on:cancel={() => {
        showSshDialog = false;
        editingSshSession = null;
      }}
    />
  {/if}
  {#if showSerialDialog}
    <SerialConnectDialog
      editSession={editingSerialSession}
      {groups}
      on:connect={(e) => onSerialConnect(e.detail)}
      on:save={(e) => onSaveSessionOnly(e.detail)}
      on:cancel={() => {
        showSerialDialog = false;
        editingSerialSession = null;
      }}
    />
  {/if}
  {#if showShellPresetDialog}
    <ShellConnectDialog
      editSession={editingShellSession}
      {groups}
      on:connect={(e) => onShellPresetConnect(e.detail)}
      on:save={(e) => onSaveSessionOnly(e.detail)}
      on:cancel={() => {
        showShellPresetDialog = false;
        editingShellSession = null;
      }}
    />
  {/if}
  {#if showNewSessionDialog}
    <NewSessionDialog
      {groups}
      initialType={newSessionInitialType}
      on:connect={(e) => onNewSessionConnect(e.detail)}
      on:save={(e) => onSaveSessionOnly(e.detail)}
      on:cancel={() => (showNewSessionDialog = false)}
    />
  {/if}
  {#if showActionDialog}
    <ActionDialog
      editAction={editingAction}
      initialPath={activeCwd ? collapseHome(activeCwd, activeHome) : ""}
      on:save={(e) => onSaveAction(e.detail)}
      on:delete={(e) => onDeleteAction(e.detail)}
      on:cancel={() => {
        showActionDialog = false;
        editingAction = null;
      }}
    />
  {/if}
  {#if showSaveAsDialog}
    <SaveAsDialog
      {groups}
      suggestedName={saveAsSuggestedName}
      on:save={(e) => onSaveAsSubmit(e.detail)}
      on:cancel={() => {
        showSaveAsDialog = false;
        saveAsPane = null;
      }}
    />
  {/if}
  {#if showSftpPanel && activeSshOptions && activePane}
    <SftpPanel
      options={activeSshOptions}
      title={activePane.title}
      on:close={() => (showSftpPanel = false)}
      on:openContextMenu={(e) => (contextMenu = e.detail)}
    />
  {/if}
  {#if showSettingsPanel && config}
    <SettingsPanel
      terminalFontFamily={config.settings.terminalFontFamily}
      terminalFontSize={config.settings.terminalFontSize}
      themes={config.settings.themes}
      activeThemeId={config.settings.activeThemeId}
      keyboardUi={config.settings.keyboardUi ?? null}
      onCheckForUpdate={checkForUpdateManually}
      {canSelfUpdate}
      on:save={(e) => onSaveSettings(e.detail)}
      on:cancel={() => (showSettingsPanel = false)}
    />
  {/if}
  {#if showShortcutsPanel}
    <ShortcutsPanel keyboard={keyboardUi} tiling={tilingWm} on:cancel={() => (showShortcutsPanel = false)} />
  {/if}
  {#if showUpdateToast && !updateDetailsOpen}
    <UpdateToast version={availableUpdate?.version ?? ""} onViewDetails={() => (updateDetailsOpen = true)} onDismiss={dismissUpdate} />
  {/if}
  {#if updateDetailsOpen && availableUpdate}
    <UpdateDialog update={availableUpdate} onDismiss={dismissUpdate} />
  {/if}
  {#if paletteStep}
    <CommandPalette step={paletteStep} on:close={closePalette} />
  {/if}
  {#if contextMenu}
    <ContextMenu x={contextMenu.x} y={contextMenu.y} items={contextMenu.items} onClose={() => (contextMenu = null)} />
  {/if}
</div>

<style>
  .app-shell {
    /* The Tauri window is transparent and exactly window-shadow-margin
       larger than this on every side, so the box-shadow below renders into
       that sliver against the desktop instead of a hard rectangle. */
    position: fixed;
    inset: var(--window-shadow-margin);
    display: flex;
    flex-direction: column;
    background: var(--surface-0);
    border-radius: var(--window-radius);
    overflow: hidden;
    box-shadow: 0 12px 32px rgba(0, 0, 0, 0.4);
  }
  /* Flush against the screen edges (maximized, fullscreen, or WM-snapped —
     see TitleBar.svelte's updateSquared) reads wrong with floating rounded
     corners/shadow, so both collapse to nothing while windowSquared is
     true — same treatment FlashPad uses for its window shell. */
  /* Keyboard-first layout: the same 14px of space around the text as
     Omarchy's own terminals (Alacritty/Ghostty padding, kitty's suggested
     window_padding_width). */
  .app-shell.keyboard {
    --terminal-padding: 14px;
    /* Less below the text: the status line under it adds its own space. */
    --terminal-padding-bottom: 6px;
  }
  .app-shell.squared {
    border-radius: 0;
    box-shadow: none;
  }
  /* One continuous bar spanning the full window, like FlashPad's
     ActionToolbar — the sidebar label and the tab strip used to be two
     separate, visually disconnected bars sitting side by side; now they're
     zones within a single row, split at the same width as the sidebar
     below so the seam lines up with the resizer. */
  .action-bar {
    flex-shrink: 0;
    display: flex;
    align-items: stretch;
    height: var(--tabstrip-height);
    background: var(--surface-1);
    border-bottom: 1px solid var(--hairline);
  }
  .action-bar-sidebar {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    padding: 0 0.4rem 0 0.3rem;
  }
  .action-bar-main {
    flex: 1;
    display: flex;
    align-items: stretch;
    min-width: 0;
  }
  .action-bar-main :global(.tabstrip) {
    flex: 1;
    min-width: 0;
  }
  .body {
    flex: 1;
    display: flex;
    min-height: 0;
  }
  .status-line {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    height: 30px;
    /* The extra bottom padding lifts the buttons off the window's bottom
       edge; it grows the bar downward only, so the gap above them to the
       terminal stays the same. */
    padding: 0 0.7rem 12px;
    color: var(--fg-tertiary);
    font-family: var(--font-mono);
    font-size: 0.7rem;
    user-select: none;
    gap: 1rem;
  }
  .status-actions {
    display: flex;
    align-items: center;
    gap: 0.35rem;
    min-width: 0;
    overflow: hidden;
  }
  .status-action {
    display: flex;
    align-items: center;
    gap: 0.35rem;
    height: 18px;
    padding: 0 0.6rem 0 0.5rem;
    border: none;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
    color: var(--fg-secondary);
    font-family: var(--font-mono);
    font-size: 0.68rem;
    line-height: 1;
    white-space: nowrap;
    cursor: pointer;
    transition:
      background 120ms ease,
      color 120ms ease;
  }
  .status-action-icon {
    width: 7px;
    height: 7px;
    flex-shrink: 0;
    fill: var(--accent);
    transition: fill 120ms ease;
  }
  .status-action:hover {
    background: var(--accent-dim);
    color: var(--fg-primary);
  }
  .status-action:active,
  .status-action.ran {
    background: var(--accent);
    color: var(--accent-fg);
  }
  .status-action:active .status-action-icon,
  .status-action.ran .status-action-icon {
    fill: var(--accent-fg);
  }
  /* The running check's answer, in the session dots' colors: filled
     accent running, filled grey stopped, hollow while unknown (not checked yet, or the check failed). */
  .status-action-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    flex-shrink: 0;
    margin-left: 0.1rem;
    box-sizing: border-box;
    border: 1px solid var(--fg-tertiary);
  }
  .status-action-dot[data-status="running"] {
    border: none;
    background: var(--status-connected);
  }
  .status-action-dot[data-status="stopped"] {
    border: none;
    background: var(--status-disconnected);
  }
  .status-action.ran .status-action-dot {
    border-color: var(--accent-fg);
  }
  .status-summary {
    margin-left: auto;
    white-space: nowrap;
  }
  .main {
    flex: 1;
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .files-btn {
    flex-shrink: 0;
    align-self: center;
    margin-right: var(--space-2);
    padding: 0.3rem 0.7rem;
    background: var(--surface-2);
    color: var(--fg-secondary);
    border: none;
    border-radius: var(--radius-md);
    font-size: 0.72rem;
    cursor: pointer;
  }
  .files-btn:hover {
    background: var(--surface-3);
    color: var(--fg-primary);
  }
  .files-btn.active {
    background: var(--accent);
    color: var(--accent-fg);
    font-weight: 600;
  }
  .session-area {
    flex: 1;
    position: relative;
    display: flex;
    min-height: 0;
  }
  .drag-strip {
    position: absolute;
    top: 0;
    left: 0;
    right: 0;
    height: var(--terminal-padding);
    z-index: 1;
  }
  .tab-panes {
    position: absolute;
    inset: 0;
    display: flex;
  }
  .tab-panes.hidden {
    display: none;
  }
</style>
