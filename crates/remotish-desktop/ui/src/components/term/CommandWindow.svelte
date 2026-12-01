<script lang="ts">
  // Kommandofönster (chattfönster / skicka kommandon till alla sessioner): skriv ett kommando
  // och skicka det till aktiv session, alla sessioner eller valda sessioner. I chattläget
  // (skicka tecken direkt) skickas varje tangent direkt, även styrtecken.
  import { SendHorizontal, Braces, Zap } from "@lucide/svelte";
  import { app } from "../../lib/state.svelte";
  import { term } from "../../lib/term-state.svelte";
  import { termApi } from "../../lib/api-term";

  let { active }: { active: boolean } = $props();

  let text = $state("");
  let escaped = $state(false);
  let history: string[] = [];
  let hpos = -1;

  const sessions = $derived(term.terminals());
  const liveCount = $derived(sessions.filter((s) => s.connected).length);

  async function send() {
    // En tom rad skickar bara Enter.
    const line = text;
    const data = line.replace(/\r?\n/g, "\r") + "\r";
    const n = await term.send(data, term.target(), escaped);
    if (n > 0) {
      if (line.trim()) history = [line, ...history.filter((h) => h !== line)].slice(0, 50);
      hpos = -1;
      text = "";
      app.status = `Skickade till ${n} session(er)`;
    }
  }

  // Tangenter som blir styrtecken eller escape-sekvenser i chattläget.
  const CHAT_KEYS: Record<string, string> = {
    Enter: "\r", Backspace: "\x7f", Tab: "\t", Escape: "\x1b", Delete: "\x1b[3~", Home: "\x1b[H", End: "\x1b[F",
    ArrowUp: "\x1b[A", ArrowDown: "\x1b[B", ArrowRight: "\x1b[C", ArrowLeft: "\x1b[D",
  };

  function chatSend(data: string) {
    termApi.send(term.target(), data, false).catch((e) => app.toast(String(e), "error"));
  }

  function chatKeydown(e: KeyboardEvent) {
    let data: string | null = null;
    if (e.ctrlKey && !e.altKey && e.key.length === 1) {
      const c = e.key.toUpperCase().charCodeAt(0);
      if (c >= 64 && c <= 95) data = String.fromCharCode(c - 64);
    } else if (CHAT_KEYS[e.key]) data = CHAT_KEYS[e.key];
    if (data === null) return;
    e.preventDefault();
    chatSend(data);
  }

  function chatInput() {
    if (!text) return;
    const data = text;
    text = "";
    chatSend(data);
  }

  function keydown(e: KeyboardEvent) {
    if (term.chat) return chatKeydown(e);
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      send();
    } else if ((e.key === "ArrowUp" || e.key === "ArrowDown") && !text.includes("\n")) {
      if (!history.length) return;
      e.preventDefault();
      hpos = Math.max(-1, Math.min(history.length - 1, hpos + (e.key === "ArrowUp" ? 1 : -1)));
      text = hpos < 0 ? "" : history[hpos];
    }
  }

  function toggle(id: number) {
    term.sendSome = term.sendSome.includes(id) ? term.sendSome.filter((x) => x !== id) : [...term.sendSome, id];
  }
</script>

<div class="cw" data-testid="command-window" class:inactive={!active}>
  <div class="head">
    <span class="label">Kommandofönster</span>
    <div class="seg" role="radiogroup" aria-label="Skicka till">
      <button role="radio" aria-checked={term.sendMode === "active"} class:on={term.sendMode === "active"} data-testid="send-active" onclick={() => term.setSendMode("active")}>Aktiv session</button>
      <button role="radio" aria-checked={term.sendMode === "all"} class:on={term.sendMode === "all"} data-testid="send-all" onclick={() => term.setSendMode("all")}>Alla ({liveCount})</button>
      <button role="radio" aria-checked={term.sendMode === "some"} class:on={term.sendMode === "some"} data-testid="send-some" onclick={() => term.setSendMode("some")}>Valda</button>
    </div>
    {#if term.sendMode === "some"}
      <div class="chips">
        {#each sessions as s (s.id)}
          <button class="chip" class:on={term.sendSome.includes(s.id)} class:off={!s.connected} title={s.status} data-testid="send-pick" onclick={() => toggle(s.id)}>{s.title} <span class="n">#{s.id}</span></button>
        {/each}
      </div>
    {/if}
    <div class="grow"></div>
    <button class="esc" class:on={term.chat} title="Skicka tecken direkt – även Ctrl-tangenter, piltangenter och Enter" aria-label="Skicka tecken direkt" aria-pressed={term.chat} data-testid="command-chat" onclick={() => term.setChat(!term.chat)}><Zap size={13} />direkt</button>
    <button class="esc" class:on={escaped} title="Tolka escape-sekvenser (\r, \t, \e, \177 …)" aria-label="Tolka escape" onclick={() => (escaped = !escaped)}><Braces size={13} />escape</button>
  </div>
  <div class="row">
    <textarea class="input mono" class:chat={term.chat} rows="1" placeholder={term.chat ? "Chattläge – varje tangent skickas direkt" : "Kommando – Enter skickar, Shift+Enter ny rad, ↑ historik"} bind:value={text} onkeydown={keydown} oninput={() => term.chat && chatInput()} data-testid="command-input"></textarea>
    <button class="btn primary" onclick={send} disabled={term.chat} data-testid="command-send"><SendHorizontal size={15} />Skicka</button>
  </div>
</div>

<style>
  .cw {
    flex: none;
    padding: 8px 12px 10px;
    border-top: 1px solid var(--border);
    background: var(--bg);
  }
  .head {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-bottom: 7px;
    min-width: 0;
  }
  .label {
    font-size: var(--text-xs);
    font-weight: 600;
    letter-spacing: 0.02em;
    color: var(--text-muted);
    white-space: nowrap;
  }
  .seg {
    display: inline-flex;
    padding: 2px;
    border-radius: var(--radius-sm);
    background: var(--bg-sunken);
    border: 1px solid var(--border);
  }
  .seg button {
    height: 22px;
    padding: 0 10px;
    border: 0;
    border-radius: var(--radius-xs);
    background: none;
    color: var(--text-muted);
    font-size: var(--text-xs);
    cursor: pointer;
    white-space: nowrap;
  }
  .seg button.on {
    background: var(--surface-active);
    color: var(--text);
    font-weight: 600;
  }
  .chips {
    display: flex;
    gap: 4px;
    overflow-x: auto;
    min-width: 0;
  }
  .chip {
    height: 22px;
    padding: 0 9px;
    border-radius: 11px;
    border: 1px solid var(--border);
    background: var(--surface);
    color: var(--text-muted);
    font-size: var(--text-xs);
    cursor: pointer;
    white-space: nowrap;
  }
  .chip.on {
    border-color: var(--accent);
    background: var(--accent-soft);
    color: var(--text);
  }
  .chip.off {
    opacity: 0.55;
  }
  .n {
    color: var(--text-faint);
  }
  .grow {
    flex: 1;
  }
  .esc {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 22px;
    padding: 0 8px;
    border: 1px solid transparent;
    border-radius: var(--radius-xs);
    background: none;
    color: var(--text-faint);
    font-size: var(--text-xs);
    cursor: pointer;
  }
  .esc.on {
    color: var(--accent);
    border-color: color-mix(in srgb, var(--accent) 40%, transparent);
    background: var(--accent-soft);
  }
  .row {
    display: flex;
    gap: 8px;
    align-items: flex-end;
  }
  textarea {
    flex: 1;
    min-height: 34px;
    max-height: 120px;
    resize: none;
    font-size: var(--text-sm);
    line-height: 1.5;
    field-sizing: content;
  }
  .inactive {
    pointer-events: none;
  }
  textarea.chat {
    border-color: color-mix(in srgb, var(--accent) 55%, var(--border));
  }
</style>
