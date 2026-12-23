<script lang="ts">
  import { onMount, onDestroy, createEventDispatcher } from "svelte";
  import { Terminal } from "@xterm/xterm";
  import { FitAddon } from "@xterm/addon-fit";
  import { WebLinksAddon } from "@xterm/addon-web-links";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import "@xterm/xterm/css/xterm.css";
  import {
    openSession,
    newSessionId,
    writeSession,
    resizeSession,
    closeSession,
    subscribeSession,
    trustHostKey,
    type Protocol,
    type SessionEvent,
    type SessionState,
    type SessionOptions,
  } from "../bridge";
  import { terminalAppearanceVersion } from "../terminalAppearance";
  import { looksLikeSudoPasswordPrompt } from "../sudoPasswordPrompt";
  import { matchShortcut } from "../shortcuts";
  import {
    highlightTerminalOutput,
    setHighlightGreen,
    setHighlightGet,
    setHighlightUrl,
    setHighlightIpv6,
  } from "../terminalHighlight";
  import { cwdFromTitle, parseOsc7 } from "../cwd";
  import Dialog from "./Dialog.svelte";

  export let protocol: Protocol = "shell";
  export let options: SessionOptions = undefined;
  export let active = true;
  /** The pane within the active tab that has keyboard focus - in a split
   * tab every pane is `active`, but only one of them is `focused`. */
  export let focused = true;

  const dispatch = createEventDispatcher<{
    state: SessionState;
    closed: { reason: string | null };
    ready: { sessionId: string };
    title: { title: string };
    cwd: { path: string };
    foreground: { command: string };
  }>();

  // Where the working directory last came from, best first: the backend
  // (a local shell's /proc, see hop-shell), the shell's own OSC 7 report,
  // or the window title. A worse source is ignored once a better one has
  // spoken, so they can't flap between two spellings of the same place.
  let cwdSource: 0 | 1 | 2 | 3 = 0;

  function reportCwd(path: string, source: 1 | 2 | 3) {
    if (source < cwdSource) return;
    cwdSource = source;
    dispatch("cwd", { path });
  }

  let container: HTMLDivElement;
  let term: Terminal;
  let fitAddon: FitAddon;
  let sessionId: string | null = null;
  let sub: { unlisten(): Promise<void> } | null = null;
  let resizeObserver: ResizeObserver;
  // Scroll indicator (see the styles below): a thin
  // bar drawn here rather than a styled native scrollbar, since WebKitGTK
  // doesn't repaint a ::-webkit-scrollbar when only a class changes. Shown
  // only while scrolled up into history, like kitty's.
  let scrolledBack = false;
  let thumbTop = 0;
  let thumbHeight = 0;
  let viewportEl: HTMLElement | null = null;

  function updateScrollIndicator() {
    if (!viewportEl || !container) return;
    const { scrollTop, scrollHeight, clientHeight } = viewportEl;
    const scrollable = scrollHeight - clientHeight;
    scrolledBack = scrollable > 1 && scrollTop < scrollable - 1;
    if (!scrolledBack) return;
    thumbHeight = Math.max(24, (clientHeight * clientHeight) / scrollHeight);
    const offset = viewportEl.getBoundingClientRect().top - container.getBoundingClientRect().top;
    thumbTop = offset + (scrollTop / scrollable) * (clientHeight - thumbHeight);
  }
  let resizeRaf: number | null = null;
  /** Persists across `data` events (not recreated per-chunk) so a multi-byte
   * UTF-8 character split across two chunks decodes correctly instead of
   * producing a replacement character at the boundary. */
  let decoder: TextDecoder;

  /** Set while an SSH connection is refused because the server's host key
   * doesn't match what Hop recorded last time — the changed-host-key
   * confirm prompt renders while this is non-null. `null` the rest of the
   * time (the vastly more common case: this never happens on a session that
   * never hit a mismatch). */
  let hostKeyMismatch: { hostId: string; fingerprint: string; keyBase64: string } | null = null;
  let trustingHostKey = false;
  let trustHostKeyError: string | null = null;

  // Offering (not silently auto-typing) the saved SSH password back
  // whenever a `sudo`-style prompt shows up, by the user's own explicit
  // choice, matching Tabby's own take on this: detecting the prompt is
  // still automatic (a malicious or compromised remote host could still
  // print a fake prompt to make this trigger), but nothing is actually
  // typed until the user presses Enter while the offer is showing - any
  // other key cancels it and proceeds as normal, so a spoofed prompt can
  // at most pop up a hint the user can ignore, not type a password on its
  // own. Mitigated further the same way the first (fully-automatic) design
  // was: only armed for an SSH session that actually connected with a
  // real password (a key-based session has no "SSH password" to reuse at
  // all), and rate-limited to one offer per detected prompt so a prompt
  // that loops/repeats can't spam the hint. The offer itself also expires
  // on its own after a while, so a stale one from a prompt long since
  // moved past can't suddenly fire off an unrelated later Enter press.
  // A rolling tail of recently-written output (not the full scrollback) -
  // needed because a prompt can arrive split across two separate `data`
  // events at a TCP segment boundary, so testing each chunk in isolation
  // would miss it. Capped in appendRecentOutput so it can't grow unbounded
  // over a long session.
  let recentOutput = "";
  let lastOfferedPasswordAt = 0;
  const OFFER_COOLDOWN_MS = 3000;
  const OFFER_TIMEOUT_MS = 15000;

  /** Non-null while the "press Enter to insert the saved password" hint is
   * showing — holds the actual password to send, so term.onData doesn't
   * need to re-derive it (or re-check it's still available) at keypress
   * time. */
  let pendingPassword: string | null = null;
  let pendingPasswordTimeout: ReturnType<typeof setTimeout> | null = null;

  function appendRecentOutput(chunk: string) {
    recentOutput = (recentOutput + chunk).slice(-256);
  }

  function cancelPendingPassword() {
    pendingPassword = null;
    if (pendingPasswordTimeout !== null) {
      clearTimeout(pendingPasswordTimeout);
      pendingPasswordTimeout = null;
    }
  }

  function maybeOfferSudoPassword() {
    if (protocol !== "ssh" || !options || !("auth" in options) || options.auth.type !== "password") return;
    if (!looksLikeSudoPasswordPrompt(recentOutput)) return;
    const now = Date.now();
    if (now - lastOfferedPasswordAt < OFFER_COOLDOWN_MS) return;
    lastOfferedPasswordAt = now;
    recentOutput = "";
    cancelPendingPassword();
    pendingPassword = options.auth.password;
    pendingPasswordTimeout = setTimeout(cancelPendingPassword, OFFER_TIMEOUT_MS);
    term.write("\r\n\x1b[33m[hop] Press Enter to insert the saved password (any other key cancels)\x1b[0m\r\n");
  }

  // fit() forces a synchronous layout read, and xterm's own onResize
  // handler (below) already tells the backend when cols/rows actually
  // change — so this only measures and resizes the grid, it never talks to
  // the backend itself. During a live window drag a ResizeObserver can fire
  // far more often than the browser paints, and each fit() was previously
  // paired with its own redundant resizeSession() call on top of the one
  // onResize already makes; both together were enough IPC + layout thrash
  // per tick to make content visibly stop updating mid-drag.
  //
  // The `active` guard matters for a different reason: the ResizeObserver
  // below watches `container` unconditionally, and a hidden tab's
  // container (display:none) reports a 0x0 content rect — without this
  // guard, fit() would resize the terminal down to a degenerate size while
  // it's off-screen, corrupting xterm's tracked cursor position (it stays
  // wrong even once the tab is shown and refit back to full size, since
  // the buffer reflow through that 0x0 intermediate state doesn't
  // reconstruct it correctly). That's what a stray blinking cursor sitting
  // mid-prompt after switching tabs turned out to be.
  function applyFit() {
    if (!term || !sessionId || !active) return;
    fitAddon.fit();
  }

  // Coalesces bursts of ResizeObserver callbacks (common during a live
  // native window resize) down to at most one fit() per animation frame.
  function scheduleFit() {
    if (resizeRaf !== null) return;
    resizeRaf = requestAnimationFrame(() => {
      resizeRaf = null;
      applyFit();
    });
  }

  // Single source of truth for both the terminal's initial construction and
  // any later live refresh (see the $: block below) — reads the same
  // --font-mono/--font-size-terminal/--ansi-* custom properties either way,
  // so a Settings change reaches this terminal the moment it's saved
  // instead of only affecting tabs opened afterward.
  function readAppearance() {
    const rootStyle = getComputedStyle(document.documentElement);
    const cssVar = (name: string) => rootStyle.getPropertyValue(name).trim();
    // Keeps the colorizer's dedicated (non-ANSI) colors in sync with the
    // current theme (light/dark, or a future palette swap) — see
    // tokens.css's --highlight-* custom properties and terminalHighlight.ts's
    // own comment on why these can't just be an ANSI code like everything
    // else it colors.
    setHighlightGreen(cssVar("--highlight-green"));
    setHighlightGet(cssVar("--highlight-get"));
    setHighlightUrl(cssVar("--highlight-url"));
    setHighlightIpv6(cssVar("--highlight-ipv6"));
    return {
      fontFamily: cssVar("--font-mono"),
      fontSize: parseInt(cssVar("--font-size-terminal")) || 14,
      theme: {
        background: cssVar("--surface-0"),
        foreground: cssVar("--fg-primary"),
        cursor: cssVar("--accent"),
        selectionBackground: cssVar("--accent-dim"),
        // Per-machine overrides (Settings) land on these custom properties
        // via App.svelte's applyTerminalColorVars — tokens.css's --ansi-*
        // defaults (xterm.js's own built-in palette) otherwise.
        black: cssVar("--ansi-black"),
        red: cssVar("--ansi-red"),
        green: cssVar("--ansi-green"),
        yellow: cssVar("--ansi-yellow"),
        blue: cssVar("--ansi-blue"),
        magenta: cssVar("--ansi-magenta"),
        cyan: cssVar("--ansi-cyan"),
        white: cssVar("--ansi-white"),
        brightBlack: cssVar("--ansi-bright-black"),
        brightRed: cssVar("--ansi-bright-red"),
        brightGreen: cssVar("--ansi-bright-green"),
        brightYellow: cssVar("--ansi-bright-yellow"),
        brightBlue: cssVar("--ansi-bright-blue"),
        brightMagenta: cssVar("--ansi-bright-magenta"),
        brightCyan: cssVar("--ansi-bright-cyan"),
        brightWhite: cssVar("--ansi-bright-white"),
      },
    };
  }

  function applyLiveAppearance() {
    if (!term) return;
    const appearance = readAppearance();
    term.options.fontFamily = appearance.fontFamily;
    term.options.fontSize = appearance.fontSize;
    term.options.theme = appearance.theme;
    // A font-size change moves cell metrics, so the grid needs re-fitting
    // the same way a container resize does.
    fitAddon?.fit();
  }

  function handleEvent(event: SessionEvent) {
    switch (event.type) {
      case "data": {
        const text = decoder.decode(new Uint8Array(event.data), { stream: true });
        term.write(highlightTerminalOutput(text));
        appendRecentOutput(text);
        maybeOfferSudoPassword();
        break;
      }
      case "state_changed":
        dispatch("state", event.state);
        break;
      case "title_changed":
        dispatch("title", { title: event.title });
        break;
      case "cwd_changed":
        reportCwd(event.path, 3);
        break;
      case "foreground_changed":
        dispatch("foreground", { command: event.command });
        break;
      case "closed":
        // Guards term.onData/onResize below against writing to a session
        // that's already gone while the pane sits disconnected waiting for
        // the user to reconnect it - reconnect() below replaces this with a
        // fresh id when that happens, same as it always has.
        sessionId = null;
        dispatch("closed", { reason: event.reason });
        break;
      case "error":
        term.write(`\r\n\x1b[31m[hop] ${event.message}\x1b[0m\r\n`);
        break;
      case "host_key_mismatch":
        hostKeyMismatch = { hostId: event.hostId, fingerprint: event.fingerprint, keyBase64: event.keyBase64 };
        break;
    }
  }

  /** Re-runs the same connect steps `onMount` performed originally — safe to
   * repeat because `term.onData`/`onResize` below close over `sessionId` by
   * reference, so they pick up the new id without being re-registered.
   * Exported so PaneGrid can call it on a specific pane's Terminal instance
   * from the tab strip's right-click "Reconnect" — see App.svelte. */
  export async function reconnect() {
    await sub?.unlisten();
    decoder = new TextDecoder();
    // A stale tail ending in a password prompt from before the disconnect
    // could otherwise still match (the regex's trailing \s* covers a
    // newline) the moment any new output arrives, even if nothing this
    // session actually printed a prompt.
    recentOutput = "";
    cancelPendingPassword();
    cwdSource = 0;
    sessionId = newSessionId();
    // Subscribed before the session exists on the backend at all — see
    // openSession's doc comment for why a local shell needs this ordering.
    sub = await subscribeSession(sessionId, handleEvent);
    dispatch("ready", { sessionId });
    await openSession(sessionId, protocol, options);
    void resizeSession(sessionId, term.cols, term.rows);
  }

  async function trustAndReconnect() {
    if (!hostKeyMismatch) return;
    trustingHostKey = true;
    trustHostKeyError = null;
    try {
      await trustHostKey(hostKeyMismatch.hostId, hostKeyMismatch.keyBase64);
      hostKeyMismatch = null;
      await reconnect();
    } catch (e) {
      trustHostKeyError = e instanceof Error ? e.message : String(e);
    } finally {
      trustingHostKey = false;
    }
  }

  function dismissHostKeyMismatch() {
    hostKeyMismatch = null;
    trustHostKeyError = null;
  }

  onMount(async () => {
    decoder = new TextDecoder();
    const appearance = readAppearance();
    term = new Terminal({
      fontFamily: appearance.fontFamily,
      fontSize: appearance.fontSize,
      theme: appearance.theme,
      cursorBlink: true,
      scrollback: 5000,
      allowProposedApi: true,
    });

    fitAddon = new FitAddon();
    term.loadAddon(fitAddon);
    // Default WebLinksAddon behavior is a bare `window.open(uri)`, which
    // inside the Tauri webview doesn't reliably reach the OS's actual
    // default browser — routing through the opener plugin's `openUrl`
    // does, the same way a native "open in browser" menu item would.
    term.loadAddon(new WebLinksAddon((_event, uri) => void openUrl(uri)));
    // Ctrl+Shift+A rather than plain Ctrl+A — matches this app's own
    // convention (see App.svelte's split-pane shortcuts) of using
    // Ctrl+Shift+<key> for anything the app wants to reserve at the
    // keyboard level, precisely because the plain combo already means
    // something to the shell. Plain Ctrl+A is readline's "move to start of
    // line," used constantly in everyday shell/vim editing — binding it to
    // select-all instead would silently break that in every session.
    // Returning `false` tells xterm.js to stop processing the event
    // (i.e. don't also send it to the shell as input) once handled here.
    term.attachCustomKeyEventHandler((event) => {
      if (event.type === "keydown" && event.ctrlKey && event.shiftKey && event.key.toLowerCase() === "a") {
        term.selectAll();
        return false;
      }
      // Copy: Ctrl+Shift+C (what Omarchy's Super+C sends Hop) or the older
      // Ctrl+Insert (what it sends terminals it knows). Neither means
      // anything to the shell, so they're swallowed even with no selection.
      const copyKey =
        event.ctrlKey && !event.altKey && (event.shiftKey ? event.key.toLowerCase() === "c" : event.key === "Insert");
      if (copyKey) {
        if (event.type === "keydown" && term.hasSelection()) void navigator.clipboard.writeText(term.getSelection());
        return false;
      }
      // App shortcuts (see shortcuts.ts) are handled by App.svelte's window
      // listener - don't also send them to the shell.
      if (matchShortcut(event)) return false;
      return true;
    });
    term.parser.registerOscHandler(7, (data) => {
      const path = parseOsc7(data);
      if (path) reportCwd(path, 2);
      return true;
    });
    term.onTitleChange((title) => {
      const path = cwdFromTitle(title);
      if (path) reportCwd(path, 1);
    });
    term.open(container);
    fitAddon.fit();

    sessionId = newSessionId();
    // Subscribed before the session exists on the backend at all — see
    // openSession's doc comment for why a local shell needs this ordering.
    sub = await subscribeSession(sessionId, handleEvent);
    dispatch("ready", { sessionId });
    await openSession(sessionId, protocol, options);

    term.onData((data) => {
      if (pendingPassword !== null) {
        const password = pendingPassword;
        cancelPendingPassword();
        if (data === "\r") {
          // Enter: insert the offered password instead of the keystroke
          // itself - the remote is still sitting at the password prompt,
          // waiting for input, so this is what actually submits it.
          if (sessionId) void writeSession(sessionId, new TextEncoder().encode(password + "\r"));
          return;
        }
        // Anything else: just cancel the offer and let this keystroke
        // through normally, same as if nothing had been offered at all.
      }
      if (sessionId) void writeSession(sessionId, new TextEncoder().encode(data));
    });

    // Resize propagation: the PTY (or remote protocol) must learn about
    // every grid change, not just the initial one — this is the classic bug
    // (resizing one side but not the other) the milestone calls out.
    viewportEl = container.querySelector<HTMLElement>(".xterm-viewport");
    viewportEl?.addEventListener("scroll", updateScrollIndicator, { passive: true });
    term.onScroll(updateScrollIndicator);

    term.onResize(({ cols, rows }) => {
      if (sessionId) void resizeSession(sessionId, cols, rows);
    });

    resizeObserver = new ResizeObserver(() => scheduleFit());
    resizeObserver.observe(container);
    // The padding can change without the container changing size (the
    // keyboard-first layout's wider --terminal-padding, see App.svelte);
    // watching xterm's own element catches that, so the grid refits
    // instead of the bottom row ending up under the window edge.
    if (term.element) resizeObserver.observe(term.element);

    void resizeSession(sessionId, term.cols, term.rows);
  });

  onDestroy(() => {
    if (resizeRaf !== null) cancelAnimationFrame(resizeRaf);
    resizeObserver?.disconnect();
    void sub?.unlisten();
    if (sessionId) void closeSession(sessionId);
    term?.dispose();
    cancelPendingPassword();
  });

  /** Gives this pane's terminal keyboard focus - App.svelte calls it (via
   * PaneGrid) after switching panes from the keyboard or closing the
   * command palette. */
  export function focus() {
    term?.focus();
  }

  /** Writes text into the session as if typed - App.svelte's folder
   * actions use it to run their command in this pane. */
  export function sendInput(text: string) {
    if (sessionId) void writeSession(sessionId, new TextEncoder().encode(text));
  }

  /** The live backend session's id, for running commands next to it (a
   * folder action's status check); null while disconnected. */
  export function getSessionId(): string | null {
    return sessionId;
  }

  // Becoming the visible tab can reveal a stale size (it was 0x0 while
  // hidden) — fit() corrects the cell grid, but xterm.js also positions a
  // hidden <textarea> (its real keyboard-input target, kept aligned with
  // the cursor cell for IME support) using those same now-stale metrics.
  // If that textarea doesn't get repositioned before it's focused again,
  // the browser's native text caret can render at a leftover pixel
  // position that happens to land mid-word in the prompt text instead of
  // at the actual cursor — term.focus() after the fit forces xterm to
  // resync it, and doubles as switching tabs actually being ready to type
  // in immediately.
  $: if (active && term && fitAddon) {
    requestAnimationFrame(() => {
      applyFit();
      if (focused) term.focus();
    });
  }

  // Switching panes from the keyboard (see App.svelte's cyclePane) changes
  // only which pane is focused, not which tab is active.
  $: if (focused && active && term) {
    requestAnimationFrame(() => term.focus());
  }

  // Fires once redundantly right after onMount creates `term` (harmless —
  // just re-applies what construction already used), then again on every
  // real settings change afterward.
  $: if (term && $terminalAppearanceVersion >= 0) {
    applyLiveAppearance();
  }
</script>

<div class="terminal-host" class:hidden={!active} bind:this={container}>
  {#if scrolledBack}
    <div class="scroll-thumb" style="top: {thumbTop}px; height: {thumbHeight}px"></div>
  {/if}
</div>

{#if hostKeyMismatch}
  <Dialog label="SSH host key changed" width="440px" on:cancel={dismissHostKeyMismatch}>
    <h2 class="title">SSH host key changed</h2>
    <p class="body">
      The key presented by <strong>{hostKeyMismatch.hostId}</strong> doesn't match the one Hop recorded last
      time (fingerprint now <code>SHA256:{hostKeyMismatch.fingerprint}</code>).
    </p>
    <p class="body">
      This is expected if the server was reinstalled or rebuilt. It can also mean the connection is being
      intercepted — only continue if you're sure the new key is legitimate.
    </p>
    {#if trustHostKeyError}
      <p class="error">{trustHostKeyError}</p>
    {/if}
    <div class="actions">
      <button class="btn" disabled={trustingHostKey} on:click={dismissHostKeyMismatch}>Cancel</button>
      <button class="btn danger" disabled={trustingHostKey} on:click={trustAndReconnect}>
        {trustingHostKey ? "Connecting…" : "Trust new key & reconnect"}
      </button>
    </div>
  </Dialog>
{/if}

<style>
  /* The inset lives on .xterm, not here: FitAddon reads this element's
     computed height - which under box-sizing: border-box already includes
     any padding set here - and only subtracts .xterm's own padding, so
     padding here made it fit one row more than the visible area holds and
     the bottom (prompt) row ended up clipped by the window edge. */
  .terminal-host {
    position: relative;
    width: 100%;
    height: 100%;
    background: var(--surface-0);
  }
  .terminal-host.hidden {
    display: none;
  }
  .terminal-host :global(.xterm) {
    height: 100%;
    padding: var(--terminal-padding, var(--space-2));
    padding-bottom: var(--terminal-padding-bottom, var(--terminal-padding, var(--space-2)));
  }
  /* xterm.js keeps a hidden <textarea> (its real keyboard-input target,
     positioned over the cursor cell for IME support) that's supposed to be
     fully invisible via opacity:0/width:0/height:0 in its own CSS —
     WebKitGTK (this app's Linux webview) doesn't reliably honor that for a
     focused element's native blinking caret, so it can render through at
     wherever xterm last positioned it, looking like a stray cursor sitting
     in the wrong spot after switching tabs. caret-color is the direct,
     standards-based way to suppress that specific rendering without
     touching the element's actual (working) input capture. Also strip our
     own global *:focus-visible ring (tokens.css) for the same element —
     programmatically focusing it (see the $: block above) can trigger that
     heuristic too, and a teal box-shadow ring reads just as much like a
     misplaced cursor as a native caret would. */
  .terminal-host :global(.xterm-helper-textarea) {
    caret-color: transparent;
  }
  .terminal-host :global(.xterm-helper-textarea:focus-visible) {
    outline: none !important;
    box-shadow: none !important;
  }
  /* Like kitty/Alacritty/Ghostty: no scrollbar while following output. The
     native one is hidden - which also gives the text its full width, and
     avoids WebKitGTK's overlay scrollbar floating over the rightmost
     columns - and .scroll-thumb below shows only while scrolled back. */
  .terminal-host :global(.xterm-viewport) {
    scrollbar-width: none;
  }
  .terminal-host :global(.xterm-viewport::-webkit-scrollbar) {
    width: 0;
    height: 0;
  }
  .scroll-thumb {
    position: absolute;
    right: 3px;
    width: 4px;
    border-radius: 2px;
    background: var(--fg-tertiary);
    opacity: 0.6;
    pointer-events: none;
    z-index: 5;
  }

  .title {
    margin: 0;
    font-size: 0.85rem;
    font-weight: 600;
    color: var(--fg-primary);
  }
  .body {
    margin: 0;
    font-size: 0.78rem;
    color: var(--fg-secondary);
    line-height: 1.4;
  }
  .error {
    margin: 0;
    font-size: 0.72rem;
    color: var(--status-error);
  }
  .actions {
    display: flex;
    justify-content: flex-end;
    gap: var(--space-2);
    margin-top: var(--space-1);
  }
  .btn {
    border: none;
    border-radius: var(--radius-md);
    background: var(--surface-3);
    color: var(--fg-primary);
    font-size: 0.78rem;
    padding: 0.4rem 0.9rem;
    cursor: pointer;
  }
  .btn:hover {
    background: var(--surface-4);
  }
  .btn:disabled {
    cursor: not-allowed;
    opacity: 0.6;
  }
  .btn.danger {
    background: var(--status-error);
    color: #fff;
    font-weight: 600;
  }
  .btn.danger:hover {
    filter: brightness(1.08);
  }
</style>
