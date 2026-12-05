<script lang="ts">
  /**
   * A session's links as quiet pills in the agent's hue: a dot for what the
   * linked terminal or browser pane is doing, its name, and — on hover or
   * keyboard focus — the way to end the link. Drawn in a chat's own bar, or
   * in a pane's tab bar for a terminal view (which has no second bar). Both
   * are `pane-chrome` containers: a pane too narrow for names keeps each
   * link as its mark, sooner in a tab bar, which is the more crowded.
   */
  import type { LinkChip } from "./linkChips";

  interface Props {
    chips: LinkChip[];
    /** Names the group for assistive tech. */
    label: string;
    variant?: "toolbar" | "tab-bar";
  }

  let { chips, label, variant = "toolbar" }: Props = $props();

  /** A crowded bar may shorten a name to this many characters and no
   *  further: enough to tell two links apart. A shorter name is never cut. */
  const NAME_FLOOR = 5;
  /** A chip's width apart from its name, in px: padding, border, the dot
   *  or mark and its gap. */
  const CHROME: Record<LinkChip["kind"], number> = { terminal: 29, browser: 42, agent: 31 };

  /** One grid column per chip, from its floor up to its full name. The
   *  floors are fixed track minimums, so they add up to the group's own
   *  minimum width: the bar around it then knows how far the group can give
   *  way, and squeezes its other items rather than cut a chip in half. A
   *  flex row cannot say that (its minimum is every name in full).
   *  0.8ch: about one letter of the interface face (1ch is its wide "0"). */
  const tracks = $derived(
    chips.map((c) => `minmax(calc(${CHROME[c.kind]}px + ${Math.min(c.label.length, NAME_FLOOR)} * 0.8ch), auto)`).join(" "),
  );
</script>

{#if chips.length > 0}
  <div class="links" class:tab-bar={variant === "tab-bar"} style:--tracks={tracks} role="group" aria-label={label}>
    {#each chips as chip (chip.key)}
      <span class="chip {chip.kind}" style:--hue={chip.hue}>
        <button class="chip-main" title={chip.title} aria-label={`${chip.label}: ${chip.title}`} onclick={chip.open}>
          {#if chip.state !== null}<span class="chip-dot {chip.state}"></span>{/if}
          {#if chip.kind === "browser"}
            <svg class="chip-mark globe" viewBox="0 0 16 16" width="10" height="10" aria-hidden="true">
              <circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" stroke-width="1.3" />
              <path d="M2 8h12M8 2c1.8 1.7 2.6 3.7 2.6 6S9.8 12.3 8 14M8 2C6.2 3.7 5.4 5.7 5.4 8s.8 4.3 2.6 6" fill="none" stroke="currentColor" stroke-width="1.1" />
            </svg>
          {:else if chip.kind === "agent"}
            <svg class="chip-mark" viewBox="0 0 16 16" width="9" height="9" aria-hidden="true">
              <path d="M8 1.5v13M1.5 8h13M3.9 3.9l8.2 8.2M12.1 3.9l-8.2 8.2" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" />
            </svg>
          {/if}
          <span class="chip-name">{chip.label}</span>
        </button>
        <button class="chip-x" title={chip.closeTitle} aria-label={chip.closeLabel} onclick={chip.close}>
          <svg viewBox="0 0 16 16" width="8" height="8" aria-hidden="true">
            <path d="M3.5 3.5l9 9M12.5 3.5l-9 9" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" />
          </svg>
        </button>
      </span>
    {/each}
  </div>
{/if}

<style>
  /* The group gives way before its neighbours do, down to its chips'
     floors (`tracks`) and no further. Free room goes to the columns
     evenly, so a short name is whole before a long one grows. The face is
     set here because the floors count in this element's `ch`. clip, not
     hidden: a hidden box scrolls to a focused chip and stays there. */
  .links {
    display: grid;
    grid-auto-flow: column;
    grid-template-columns: var(--tracks);
    justify-content: start;
    align-items: center;
    gap: 4px;
    overflow: hidden;
    overflow: clip;
    font-family: var(--name-font);
    font-size: var(--text-xs);
  }

  /* One chip = the visible bond: agent hue, quiet until something happens.
     Chips share a crowded bar by shrinking their names, never by dropping
     a link out of sight. */
  .chip {
    position: relative;
    display: flex;
    align-items: center;
    height: var(--link-chip-height, 18px);
    border: 1px solid hsl(var(--hue) 45% 55% / 0.45);
    border-radius: 999px;
    background: hsl(var(--hue) 50% 55% / 0.08);
    color: var(--fg);
    min-width: 0;
    max-width: 150px;
    overflow: hidden;
    transition:
      border-color 0.12s ease,
      background-color 0.12s ease;
  }

  .chip:hover,
  .chip:focus-within {
    border-color: hsl(var(--hue) 45% 55% / 0.7);
    background: hsl(var(--hue) 50% 55% / 0.13);
  }

  .chip-main {
    appearance: none;
    border: none;
    background: none;
    display: flex;
    align-items: center;
    gap: 5px;
    height: 100%;
    padding: 0 8px 0 7px;
    font: inherit;
    color: inherit;
    cursor: pointer;
    min-width: 0;
  }

  .chip-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .chip-mark {
    flex: none;
    color: hsl(var(--hue) 55% 55%);
  }

  /* The globe sits close to its dot: one mark, two facts (state, kind). */
  .chip-mark.globe {
    margin-left: -2px;
  }

  .chip-dot {
    flex: none;
    width: 7px;
    height: 7px;
    border-radius: 50%;
  }

  /* Dot states: what the linked terminal or browser pane is doing now. */
  .chip-dot.ready {
    background: hsl(var(--hue) 40% 55% / 0.55);
  }

  .chip-dot.busy {
    background: var(--accent);
  }

  .chip-dot.quiet {
    background: none;
    border: 1px solid var(--muted);
    opacity: 0.6;
  }

  /* Agent exec queued: hollow agent-hue ring, waiting its turn. */
  .chip-dot.queued {
    background: none;
    border: 1.5px solid hsl(var(--hue) 60% 55%);
  }

  /* Agent exec running: the leash is being pulled — a gentle hue pulse. The
     halo is a STATIC disc on a pseudo-element breathed via transform/opacity
     (composited) instead of box-shadow keyframes (a repaint per frame for
     the whole agent turn). */
  .chip-dot.exec {
    position: relative;
    background: hsl(var(--hue) 65% 55%);
  }

  .chip-dot.exec::after {
    content: "";
    position: absolute;
    inset: -3.5px;
    pointer-events: none;
    border-radius: 50%;
    background: hsl(var(--hue) 65% 55% / 0.35);
    opacity: 0;
    transform: scale(0.5);
    animation: chip-pulse 1.4s ease-in-out infinite;
  }

  @keyframes chip-pulse {
    50% {
      opacity: 1;
      transform: scale(1);
    }
  }

  /* Hidden document: nobody sees the pulse — stop burning frames (the
     html.app-hidden contract; see app.css). */
  :global(html.app-hidden) .chip-dot.exec::after {
    animation-play-state: paused;
  }

  @media (prefers-reduced-motion: reduce) {
    .chip-dot.exec::after {
      animation: none;
      opacity: 0.7;
      transform: none;
    }
  }

  /* Ending a link lies OVER the name's tail, on the chip's own surface: it
     costs no width at rest and moves nothing when it appears. */
  .chip-x {
    appearance: none;
    position: absolute;
    top: 0;
    right: 0;
    bottom: 0;
    width: 22px;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 0 0 0 4px;
    border: none;
    color: var(--muted);
    background-color: var(--term-bg);
    background-image: linear-gradient(hsl(var(--hue) 50% 55% / 0.13), hsl(var(--hue) 50% 55% / 0.13));
    -webkit-mask-image: linear-gradient(to right, transparent, #000 7px);
    mask-image: linear-gradient(to right, transparent, #000 7px);
    cursor: pointer;
    opacity: 0;
    transition:
      opacity 0.12s ease,
      color 0.12s ease;
  }

  .chip:hover .chip-x,
  .chip-x:focus-visible {
    opacity: 1;
  }

  .chip-x:hover,
  .chip-x:focus-visible {
    color: var(--fg);
  }

  .chip-main:focus-visible,
  .chip-x:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: -2px;
    border-radius: 999px;
  }

  /* A mid-width pane caps a name sooner, so several links still fit. */
  @container pane-chrome (max-width: 780px) {
    .chip {
      max-width: 104px;
    }
  }

  /* Too narrow for names: every link stays, as its mark alone (the name is
     in its tooltip, and ending the link is in the terminal's own link menu).
     The ring goes with the name — a ringed dot reads as a radio button. */
  @container pane-chrome (max-width: 480px) {
    .links {
      grid-template-columns: none;
      grid-auto-columns: max-content;
    }
    .chip {
      border-color: transparent;
      background: none;
    }
    .chip:hover,
    .chip:focus-within {
      border-color: transparent;
      background: var(--pane-control-hover);
    }
    .chip-name,
    .chip-x {
      display: none;
    }
    .chip-main {
      padding: 0 5px;
    }
  }
  @container pane-chrome (max-width: 620px) {
    .links.tab-bar {
      grid-template-columns: none;
      grid-auto-columns: max-content;
    }
    .tab-bar .chip {
      border-color: transparent;
      background: none;
    }
    .tab-bar .chip:hover,
    .tab-bar .chip:focus-within {
      border-color: transparent;
      background: var(--pane-control-hover);
    }
    .tab-bar .chip-name,
    .tab-bar .chip-x {
      display: none;
    }
    .tab-bar .chip-main {
      padding: 0 5px;
    }
  }
</style>
