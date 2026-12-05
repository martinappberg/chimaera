<script lang="ts" module>
  /** The running-version stamp in the rail's footer (Home passes it; other
   *  surfaces leave it out and the footer shows only its two links). */
  export interface VersionStamp {
    /** Visible text: "v0.81.2" or "dev·<hash>". */
    label: string;
    /** The version a bug report names: "0.81.2" or "dev·<hash>". */
    version: string;
    /** A newer release the daemon knows of, or null. */
    newer: string | null;
    title: string;
    onpointerenter: () => void;
    onclick: () => void;
  }
</script>

<script lang="ts">
  import BrandMark from "../shared/BrandMark.svelte";
  import { keyHintSuffix } from "../shared/keybindings";
  import { bugReportUrl, currentOs, REPO_URL } from "../shared/project";
  import { openInSystemBrowser } from "../shared/urlOpen";

  let { active, onHome, onSettings, stamp }: {
    active: "workspaces" | "settings";
    onHome: () => void;
    onSettings: () => void;
    stamp?: VersionStamp | null;
  } = $props();
</script>

<nav class="home-navigation" aria-label="Chimaera">
  <div class="brand"><BrandMark size={23} title="Chimaera" /><span>chimaera</span></div>
  <button class="home-link" class:active={active === "workspaces"} aria-current={active === "workspaces" ? "page" : undefined} onclick={onHome}>
    <svg viewBox="0 0 18 18" width="17" height="17" aria-hidden="true"><rect x="2.5" y="3" width="13" height="12" rx="2" fill="none" stroke="currentColor" stroke-width="1.3" /><path d="M2.5 7h13M7 7v8" fill="none" stroke="currentColor" stroke-width="1.3" /></svg>
    <span>Workspaces</span>
  </button>
  <div class="utilities">
    <button class:active={active === "settings"} aria-current={active === "settings" ? "page" : undefined} onclick={onSettings} title={`Settings${keyHintSuffix("settings")}`}>
      <svg viewBox="0 0 18 18" width="17" height="17" aria-hidden="true"><path d="M3 5h12M3 13h12" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" /><circle cx="6" cy="5" r="2" fill="var(--rail-bg)" stroke="currentColor" stroke-width="1.3" /><circle cx="12" cy="13" r="2" fill="var(--rail-bg)" stroke="currentColor" stroke-width="1.3" /></svg>
      <span>Settings</span>
    </button>
    <div class="footer">
      {#if stamp}
        <!-- The mark names the DAEMON serving this window (it outlives app
             reinstalls, so its version is the one that matters, and a dev
             daemon says so). A click is an explicit update check. -->
        <button class="version-mark" class:newer={stamp.newer !== null} title={stamp.title}
          onpointerenter={stamp.onpointerenter} onclick={stamp.onclick}
          >{stamp.label}{#if stamp.newer !== null}<span class="newer-tag">{` · ${stamp.newer} available`}</span>{/if}</button>
      {/if}
      <div class="links">
        <button class="icon-btn" title="Chimaera on GitHub" aria-label="Chimaera on GitHub" onclick={() => openInSystemBrowser(REPO_URL)}>
          <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true"><path fill="currentColor" d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.01 8.01 0 0 0 16 8c0-4.42-3.58-8-8-8z" /></svg>
        </button>
        <button class="icon-btn" title="Report a bug" aria-label="Report a bug"
          onclick={() => openInSystemBrowser(bugReportUrl({ version: stamp?.version, os: currentOs() }))}>
          <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"><path d="M6 5.6V5a2 2 0 0 1 4 0v.6" /><rect x="4.75" y="5.6" width="6.5" height="8.4" rx="3.25" /><path d="M8 8.6V14M6.6 3.3 5.6 2.2M9.4 3.3l1-1.1M4.75 9.4H2.4M11.25 9.4h2.35M4.9 7.2 2.9 6.2M11.1 7.2l2-1M5 11.8l-2.1 1.1M11 11.8l2.1 1.1" /></svg>
        </button>
      </div>
    </div>
  </div>
</nav>

<style>
  .home-navigation { width: 200px; flex: 0 0 200px; align-self: stretch; display: flex; flex-direction: column; gap: 30px; padding: 54px 12px 20px; box-sizing: border-box; border-right: 1px solid var(--edge); background: var(--rail-bg); }
  .brand { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; padding: 0 8px; color: var(--fg); }
  .brand > span { font-size: 18px; letter-spacing: -.035em; font-weight: 550; }
  button { display: flex; align-items: center; gap: 10px; width: 100%; padding: 10px; border: 0; border-radius: 6px; background: transparent; color: var(--muted); font: inherit; font-size: var(--text-sm); text-align: left; cursor: pointer; white-space: nowrap; }
  button svg { flex: none; }
  button:hover { color: var(--fg); background: var(--row-hover); }
  button.active { background: var(--row-active); color: var(--fg); }
  button:focus-visible { outline: 2px solid var(--focus-ring); outline-offset: 2px; }
  .utilities { margin-top: auto; display: flex; flex-direction: column; gap: 4px; }
  /* Version on the left, the two links on the right. The left inset matches
     the Settings icon's, and the links' glyphs end the same 10px from the
     edge, so the footer sits on the rail's icon grid. */
  .footer { display: flex; align-items: center; gap: 8px; min-width: 0; margin-top: 8px; padding: 10px 4px 0 10px; border-top: 1px solid var(--edge); }
  .links { display: flex; align-items: center; gap: 2px; flex: none; margin-left: auto; }
  .footer .icon-btn { flex: none; justify-content: center; width: 28px; height: 28px; padding: 0; gap: 0; }
  .footer .icon-btn svg { display: block; }
  /* Plain text that ellipsizes before it ever pushes the links. */
  .version-mark { display: block; flex: 0 1 auto; width: auto; min-width: 0; padding: 0; overflow: hidden; text-overflow: ellipsis; font-family: var(--mono); font-size: var(--text-xs); letter-spacing: .01em; color: var(--muted); opacity: .75; user-select: none; transition: opacity .15s ease, color .15s ease; }
  .version-mark:hover { background: none; opacity: 1; }
  .version-mark.newer { opacity: 1; }
  .newer-tag { color: var(--accent); }
  @media (max-width: 700px) {
    .home-navigation { width: 100%; flex: none; display: grid; grid-template-columns: 1fr auto; gap: 14px 8px; padding: 14px 16px 10px; border-right: 0; border-bottom: 1px solid var(--edge); }
    /* Clear the window's own controls: macOS's traffic lights, and the
       Windows title row (the app-menu mark and the window buttons). */
    :global(.native-titlebar-overlay) .home-navigation { padding-top: 48px; }
    :global(html.windows-title-bar) .home-navigation { padding-top: calc(var(--title-bar-height) + 10px); }
    .brand { padding: 0; }
    .home-link { grid-row: 2; width: fit-content; }
    .utilities { grid-row: 2; grid-column: 2; margin: 0; flex-direction: row; align-items: center; gap: 2px; }
    .utilities button { width: auto; padding: 9px 8px; gap: 6px; }
    .utilities button svg { display: none; }
    /* The top bar keeps the two links, before Settings; the version stays on
       the wide rail. */
    .footer { order: -1; margin: 0; padding: 0; border: 0; gap: 0; }
    .version-mark { display: none; }
    .footer .icon-btn { width: 34px; height: 40px; padding: 0; }
    .utilities .footer .icon-btn svg { display: block; }
    button { min-height: 40px; }
  }
  @media (max-width: 380px) {
    .home-navigation { padding-left: 12px; padding-right: 12px; }
    button { font-size: var(--text-xs); gap: 7px; padding: 9px 8px; }
    .footer .icon-btn { width: 30px; padding: 0; }
  }
</style>
