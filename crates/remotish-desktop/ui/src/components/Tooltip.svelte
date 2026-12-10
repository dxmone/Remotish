<script lang="ts">
  // Tooltips som visas direkt: webbvyns egna (title-attributet) visas först efter en fast
  // fördröjning. Under hovringen flyttas elementets title till den här rutan (och tillbaka när
  // pekaren lämnar det), så att den inbyggda inte också visas.
  import { onMount } from "svelte";

  let text = $state("");
  let x = $state(0);
  let y = $state(0);
  let below = $state(true);
  let el: HTMLElement | null = null;
  let saved = "";
  let tip: HTMLDivElement | undefined = $state();

  function restore() {
    if (el && saved && !el.hasAttribute("title")) el.setAttribute("title", saved);
    el = null;
    saved = "";
    text = "";
  }

  function place(target: HTMLElement) {
    const r = target.getBoundingClientRect();
    below = r.bottom + 34 < innerHeight;
    x = r.left + r.width / 2;
    y = below ? r.bottom + 6 : r.top - 6;
  }

  function over(e: PointerEvent) {
    if (e.pointerType === "touch") return;
    const target = (e.target as Element | null)?.closest?.("[title]") as HTMLElement | null;
    if (target === el) {
      // Svelte kan ha satt title igen medan pekaren vilar på elementet.
      if (el?.hasAttribute("title")) {
        saved = el.getAttribute("title") ?? saved;
        el.removeAttribute("title");
        text = saved;
      }
      return;
    }
    restore();
    if (!target) return;
    const t = target.getAttribute("title")?.trim();
    if (!t) return;
    el = target;
    saved = target.getAttribute("title") ?? "";
    target.removeAttribute("title");
    // Skärmläsare: texten finns kvar som namn när elementet saknar ett.
    if (!target.hasAttribute("aria-label") && !target.textContent?.trim()) target.setAttribute("aria-label", t);
    text = t;
    place(target);
  }

  function out(e: PointerEvent) {
    if (!el) return;
    const to = e.relatedTarget as Node | null;
    if (to && el.contains(to)) return;
    restore();
  }

  onMount(() => {
    const hide = () => restore();
    document.addEventListener("pointerover", over, true);
    document.addEventListener("pointerout", out, true);
    document.addEventListener("pointerdown", hide, true);
    document.addEventListener("keydown", hide, true);
    document.addEventListener("scroll", hide, true);
    addEventListener("blur", hide);
    return () => {
      restore();
      document.removeEventListener("pointerover", over, true);
      document.removeEventListener("pointerout", out, true);
      document.removeEventListener("pointerdown", hide, true);
      document.removeEventListener("keydown", hide, true);
      document.removeEventListener("scroll", hide, true);
      removeEventListener("blur", hide);
    };
  });

  // Håll rutan inom fönstret.
  let shift = $state(0);
  $effect(() => {
    void text;
    void x;
    if (!tip) return;
    const w = tip.offsetWidth;
    const left = x - w / 2;
    shift = left < 6 ? 6 - left : left + w > innerWidth - 6 ? innerWidth - 6 - (left + w) : 0;
  });
</script>

{#if text}
  <div bind:this={tip} class="tip" class:above={!below} style:left="{x + shift}px" style:top="{y}px" role="tooltip" data-testid="tooltip">{text}</div>
{/if}

<style>
  .tip {
    position: fixed;
    z-index: 1000;
    transform: translateX(-50%);
    max-width: 360px;
    padding: 5px 9px;
    border: 1px solid var(--border-strong);
    border-radius: var(--radius-sm);
    background: var(--surface);
    color: var(--text);
    box-shadow: var(--shadow-lg);
    font-size: 12px;
    line-height: 1.35;
    white-space: pre-line;
    pointer-events: none;
  }
  .tip.above {
    transform: translate(-50%, -100%);
  }
</style>
