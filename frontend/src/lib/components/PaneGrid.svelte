<script lang="ts">
  import Terminal from "./Terminal.svelte";
  import RdpView from "./RdpView.svelte";
  import PaneResizer from "./PaneResizer.svelte";
  import { collectResizers, computePaneRects, type PaneLayout, type PaneState } from "../panes";
  import type { RdpConnectOptions, SessionState } from "../bridge";

  export let node: PaneLayout;
  export let panes: Record<string, PaneState>;
  export let activePaneId: string;
  /** Whether the tab that owns this grid is the one currently shown — passed
   * straight through to every pane's Terminal/RdpView `active` prop, same
   * value for every pane in the tree (it's about tab visibility, not which
   * pane has focus within it). */
  export let active: boolean;
  /** Only true once this tab actually has more than one pane — a
   * single-pane tab renders with zero extra chrome, identical to before
   * split panes existed. */
  export let showHeader: boolean;
  /** Keyboard-first layout (see App.svelte): panes close with
   * Ctrl+Shift+W there, so their headers have no close button. */
  export let keyboard = false;

  export let onFocusPane: (id: string) => void;
  export let onClosePane: (id: string) => void;
  export let onResizeSplit: (splitId: string, sizes: number[]) => void;
  export let onPaneState: (id: string, state: SessionState) => void;
  export let onPaneTitle: (id: string, title: string) => void;
  export let onPaneCwd: (id: string, path: string) => void;
  export let onPaneForeground: (id: string, command: string) => void;
  export let onPaneClosed: (id: string) => void;

  let containerEl: HTMLDivElement | undefined;

  // Keyed by paneId, not tied to the paneRects/{#each} identity below - only
  // used to reach a specific pane's live Terminal/RdpView instance for
  // reconnectPane, never read reactively.
  let paneRefs: Record<string, Terminal | RdpView> = {};

  /** Called from App.svelte (via the tab strip's right-click "Reconnect")
   * with the paneId to reconnect - both Terminal and RdpView expose their
   * own `reconnect()` that reuses the existing terminal/canvas and just
   * opens a fresh session, so this only has to find the right instance. */
  export function reconnectPane(paneId: string) {
    void paneRefs[paneId]?.reconnect();
  }

  /** Moves keyboard focus to a pane's terminal (RDP panes take input
   * through their canvas, so they're left as they are). */
  export function focusPane(paneId: string) {
    const ref = paneRefs[paneId];
    if (ref && "focus" in ref) ref.focus();
  }

  /** Types text into a pane's terminal (RDP panes have none, so they're
   * skipped). */
  export function sendToPane(paneId: string, text: string) {
    const ref = paneRefs[paneId];
    if (ref && "sendInput" in ref) ref.sendInput(text);
  }

  /** A terminal pane's live backend session id (null for RDP, or while
   * disconnected). */
  export function paneSessionId(paneId: string): string | null {
    const ref = paneRefs[paneId];
    return ref && "getSessionId" in ref ? ref.getSessionId() : null;
  }

  // Pure percentage math, recomputed whenever the tree shape or sizes
  // change — deliberately NOT what drives which Terminal/RdpView components
  // exist. Those render from a flat {#each} keyed only by paneId (below),
  // which never changes for a pane's lifetime, so a split (which changes a
  // leaf's position in its parent's children array) only ever produces a
  // style update here, never a remount of an already-running session.
  $: paneRects = computePaneRects(node);
  $: resizers = collectResizers(node);
</script>

<div class="pane-grid" bind:this={containerEl}>
  {#each Object.entries(paneRects) as [paneId, rect] (paneId)}
    {@const pane = panes[paneId]}
    {#if pane}
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div
        class="pane-leaf"
        class:focused={showHeader && paneId === activePaneId}
        style="left: {rect.left}%; top: {rect.top}%; width: {rect.width}%; height: {rect.height}%;"
        on:mousedown={() => onFocusPane(paneId)}
      >
        {#if showHeader}
          <div class="pane-header">
            <span class="pane-dot" data-state={pane.state} data-protocol={pane.protocol}></span>
            <span class="pane-title">{pane.title}</span>
            {#if !keyboard}
              <span
                class="pane-close"
                role="button"
                tabindex="0"
                aria-label="Close pane"
                title="Close pane"
                on:click|stopPropagation={() => onClosePane(paneId)}
                on:keydown|stopPropagation={(e) => e.key === "Enter" && onClosePane(paneId)}
              >
                ×
              </span>
            {/if}
          </div>
        {/if}
        <div class="pane-body">
          {#if pane.protocol === "rdp"}
            <RdpView
              bind:this={paneRefs[paneId]}
              options={pane.options as RdpConnectOptions}
              {active}
              on:state={(e) => onPaneState(paneId, e.detail)}
              on:closed={() => onPaneClosed(paneId)}
            />
          {:else}
            <Terminal
              bind:this={paneRefs[paneId]}
              protocol={pane.protocol}
              options={pane.options}
              {active}
              focused={active && paneId === activePaneId}
              on:state={(e) => onPaneState(paneId, e.detail)}
              on:title={(e) => onPaneTitle(paneId, e.detail.title)}
              on:cwd={(e) => onPaneCwd(paneId, e.detail.path)}
              on:foreground={(e) => onPaneForeground(paneId, e.detail.command)}
              on:closed={() => onPaneClosed(paneId)}
            />
          {/if}
        </div>
      </div>
    {/if}
  {/each}
  {#each resizers as r (r.splitId + "-" + r.index)}
    <PaneResizer descriptor={r} {containerEl} onResize={onResizeSplit} />
  {/each}
</div>

<style>
  .pane-grid {
    position: relative;
    flex: 1;
    min-width: 0;
    min-height: 0;
  }
  .pane-leaf {
    position: absolute;
    box-sizing: border-box;
    display: flex;
    flex-direction: column;
  }
  .pane-leaf.focused {
    outline: 1px solid var(--accent);
    outline-offset: -1px;
  }
  .pane-header {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    gap: var(--space-2);
    height: 22px;
    padding: 0 var(--space-2);
    background: var(--surface-1);
    border-bottom: 1px solid var(--hairline);
  }
  .pane-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--status-disconnected);
    flex-shrink: 0;
  }
  .pane-dot[data-state="connecting"] {
    background: var(--status-connecting);
  }
  .pane-dot[data-state="connected"] {
    /* --status-connected-default (plain grey by default, see tokens.css's
       own note), matching the sidebar's own non-SSH session icon color
       (SessionTree/FolderNode's plain .session-icon) — only an SSH pane
       earns --status-connected itself, same distinction the sidebar
       already draws. */
    background: var(--status-connected-default);
  }
  .pane-dot[data-state="connected"][data-protocol="ssh"] {
    background: var(--status-connected);
  }
  .pane-dot[data-state="disconnected"] {
    background: var(--status-disconnected);
  }
  .pane-title {
    flex: 1;
    min-width: 0;
    font-size: 0.7rem;
    color: var(--fg-secondary);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .pane-close {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    padding: 0 0.3rem;
    color: var(--fg-tertiary);
    border-radius: var(--radius-sm);
    line-height: 1;
  }
  .pane-close:hover {
    color: var(--fg-primary);
    background: var(--surface-4);
  }
  .pane-body {
    flex: 1;
    min-width: 0;
    min-height: 0;
    position: relative;
    display: flex;
  }
  .pane-body :global(.terminal-host),
  .pane-body :global(.rdp-view) {
    flex: 1;
    min-width: 0;
    min-height: 0;
  }
</style>
