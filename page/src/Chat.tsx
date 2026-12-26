import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import { Button, Markdown, ShieldIcon } from "solid-ditto";
import { AgentChat, AgentPicker, ChatHistory, ComposerChip, CONTEXT_BUDGETS, EmptyState, NewChatButton, Suggestions, type Ai, type AgentChoice, type AgentChoices, type ChatProposal, type ChatState, type ChatSummary } from "solid-ditto/chat";
import type { Item } from "./api.gen";
import { size } from "./format";
import { offered } from "./Items";
import { fromHome, middleTruncate } from "./paths";
import type { MemoryGroup } from "./memoryTypes";
import { FIRST_CHOICE, MAX_CLEAN, proposedGroup, proposedGroups, proposedIds, stoppedIds, stopRuns, type PageStore } from "./store";

/** The chat before the first message: empty, its composer starting one. */
const NONE: ChatState = { format: 1, id: "", status: "idle", items: [], queue: [], queue_held: false, context: null };

/** How many suggested items a card names before it gives the rest as a count. */
const NAMED = 3;

/** The AIs the composer's picker offers, as eevee-chat names them. */
const AIS = [
  { id: "claude", label: "Claude Code" },
  { id: "codex", label: "Codex" },
  { id: "devin", label: "Devin" },
] as const;

/** What the empty chat's starter sends: the agent looks over the disk and answers with one plan,
 * then cleans on Matt's go-ahead. */
export const STARTER = "Let's do a disk audit and cleanup.";

/** The questions the empty chat suggests, each sent as it reads. */
export const SUGGESTED = ["What can I delete?", "Free 100 GiB", "What's using memory?", "Why is my Mac slow?"] as const;

/** What a fresh install's first chat runs. */

/** The composer's chip's menu, one item per `chat_level`: its word, and what the level lets the
 * agent do. A level applies from the chat's next message. */
const LEVELS = [
  { value: "auto", label: "Auto", description: "Runs what its mode judges safe without asking; deletes only through Trubbish's clean, after a fresh check", icon: ShieldIcon },
  { value: "ask", label: "Ask", description: "Asks before anything but reads", icon: ShieldIcon },
] as const;

/** `choice` compacting at `budget`, or at its AI's default without one. */
export function withBudget(choice: AgentChoice, budget: number | undefined): AgentChoice {
  const { ai, model, effort } = choice;
  return { ai, ...(model ? { model } : {}), ...(effort ? { effort } : {}), ...(budget ? { context_budget: budget } : {}) };
}

/**
 * `text` with each line break kept: Markdown joins a paragraph's lines, so each line but the
 * last of a paragraph ends in a hard break (two spaces), outside code blocks.
 */
export function keepBreaks(text: string): string {
  let fenced = false;
  const lines = text.split("\n");
  return lines
    .map((line, index) => {
      if (/^\s*(```|~~~)/.test(line)) fenced = !fenced;
      const next = lines[index + 1];
      return !fenced && next !== undefined && line.trim() !== "" && next.trim() !== "" && !line.endsWith("  ") ? `${line}  ` : line;
    })
    .join("\n");
}

/** The agent's words as Markdown, which Ditto renders as untrusted text: no HTML, no images, and
 * only http(s) links. */
const said = (text: () => string) => <Markdown content={keepBreaks(text())} />;

/**
 * The chat with Trubbish's agent, beside the page: solid-ditto's AgentChat over eevee-chat's
 * format, the agent's words drawn as Markdown, since they come from what it read on the disk.
 * Its header holds the title, the past chats (Ditto's ChatHistory, from `chat-list`, each opened
 * with `chat-open`), and New chat. The composer's chip says how the agent runs, Auto or Ask
 * (`chat_level`), and switches it: to Ask at once, to Auto through Prompting Time's confirmation.
 * The picker by Send chooses the AI, model, and effort (Ditto's compact AgentPicker): a model or
 * effort applies from the chat's next message, another AI starts a new chat. Beside it Ditto's
 * ring says how full the agent's context is, and its popover the size the agent compacts at
 * (`chat-choose`'s `context_budget`), which applies from the chat's next message. The agent's
 * suggestions are cards whose Clean these runs the `clean` action for exactly the card's items,
 * which Prompting Time confirms and the agent can't press, and whose Add to selection checks them
 * on the page. The agent cleans Can be deleted build output and caches itself, with its `clean`
 * tool. An empty chat offers Clean up with the agent, which starts the cleanup: one plan, then one
 * go-ahead.
 *
 * Beside the page it is the page's complementary landmark; `inMain`, in a narrow pane where the
 * page's main landmark holds it, it is a region instead, as a complementary one belongs at the top.
 */
export function Chat(props: { store: PageStore; inMain?: boolean }) {
  const chat = () => props.store.state.chat;
  // After New chat, or another AI, the panel is empty until the next message starts the new chat.
  const [fresh, setFresh] = createSignal(false);
  // A chat started outside the panel, such as by the Memory tab's Ask the agent, shows here.
  createEffect(
    () => chat()?.chat_id,
    () => {
      setFresh(false);
    },
  );
  const shown = () => (chat()?.chat_id && !fresh() ? chat() : null);
  /** What the picker shows: the shown chat's choice, else what a new chat starts with. */
  const choice = (): AgentChoice => {
    const now = shown();
    if (now?.ai) return { ai: now.ai, ...(now.model ? { model: now.model } : {}), ...(now.effort ? { effort: now.effort } : {}), ...(now.context_budget ? { context_budget: now.context_budget } : {}) };
    return chat()?.next ?? FIRST_CHOICE;
  };
  const [choices, setChoices] = createSignal<AgentChoices | undefined>(undefined);
  const [loading, setLoading] = createSignal(false);
  const [listError, setListError] = createSignal<string | null>(null);
  // Each AI's list is refreshed at most once a visit when it comes back stale.
  const refreshed = new Set<string>();
  const list = async (ai: Ai, refresh: boolean) => {
    if (refresh) setLoading(true);
    try {
      const listed = await props.store.chat.choices(ai, refresh);
      setListError(null);
      if (choice().ai === ai) setChoices(listed);
      if (listed.stale && !refreshed.has(ai)) {
        refreshed.add(ai);
        void list(ai, true);
      }
    } catch (error) {
      setListError(`Can't list ${AIS.find((known) => known.id === ai)?.label ?? ai}'s models: ${error instanceof Error ? error.message : String(error)}`);
    } finally {
      if (refresh) setLoading(false);
    }
  };
  // The picker's AI's list, read when the AI changes.
  let asked: Ai | undefined;
  createEffect(
    () => choice().ai,
    (ai) => {
      if (ai === asked) return;
      asked = ai;
      void list(ai, false);
    },
  );

  // The past chats: the first page for the search, read again when the shown chat or its status
  // changes, so the list's times and running dots keep up; Load more appends older pages.
  const [chats, setChats] = createSignal<readonly ChatSummary[]>([]);
  const [older, setOlder] = createSignal<string | null>(null);
  const [listing, setListing] = createSignal(false);
  const [historyError, setHistoryError] = createSignal<string | null>(null);
  let query = "";
  let listings = 0;
  const listChats = async (more: boolean) => {
    const number = ++listings;
    setListing(true);
    try {
      const page = await props.store.chat.list(query, more ? older() : null);
      if (number !== listings) return;
      setChats(more ? [...chats(), ...page.chats] : page.chats);
      setOlder(page.next);
      setHistoryError(null);
    } catch (error) {
      if (number === listings) setHistoryError(`Can't list the chats: ${error instanceof Error ? error.message : String(error)}`);
    } finally {
      if (number === listings) setListing(false);
    }
  };
  createEffect(
    () => `${chat()?.chat_id ?? ""} ${chat()?.chat?.status ?? ""}`,
    () => void listChats(false),
  );
  const openChat = async (id: string) => {
    if (await props.store.chat.open(id)) setFresh(false);
  };

  /** Sends a message, starting the new chat after New chat or another AI. Resolves to false when
   * it didn't send, and AgentChat puts the message back in the composer. */
  const send = async (text: string) => {
    const sent = fresh() || !chat()?.chat_id ? await props.store.chat.newChat(text, choice()) : await props.store.chat.send(text);
    if (sent) setFresh(false);
    return sent;
  };
  const steer = async (message: { text: string } | { queued: string }) => {
    if ("text" in message && fresh()) return send(message.text);
    return props.store.chat.steer(message);
  };
  const choose = (picked: AgentChoice) => void props.store.chat.choose(picked, shown() !== null);
  const newChat = async (ai: Ai) => {
    if (await props.store.chat.choose({ ai }, false)) setFresh(true);
  };
  const running = () => props.store.state.view?.running ?? true;
  return (
    <aside class="t-chat" role={props.inMain ? "region" : undefined} aria-labelledby="chat-heading">
      <Show when={!running()}>
        <p class="t-quiet t-chat-note">Trubbish isn't running, so a message waits until it starts.</p>
      </Show>
      <Show when={props.store.state.chatError ?? listError() ?? historyError()}>
        {(error) => (
          <p class="t-error t-chat-note" role="status">
            {error()}
          </p>
        )}
      </Show>
      <AgentChat
        state={shown()?.chat ?? NONE}
        // A new chat, still empty, has no older items, whatever the chat it replaces holds.
        hasOlder={shown() !== null && props.store.chat.hasOlder()}
        onLoadOlder={props.store.chat.loadOlder}
        label="Message Trubbish"
        // Under the h2 "Ask Trubbish", a proposal's or a question's title is an h3.
        headingLevel={3}
        placeholder="Ask about your disk, memory, or CPU…"
        header={
          <>
            <h2 id="chat-heading">Ask Trubbish</h2>
            <ChatHistory
              chats={chats()}
              current={shown()?.chat_id ?? undefined}
              ais={AIS}
              loading={listing()}
              onOpen={(id) => void openChat(id)}
              onSearch={(text) => {
                query = text;
                void listChats(false);
              }}
              onMore={older() ? () => void listChats(true) : undefined}
            />
            <NewChatButton onClick={() => setFresh(true)} />
          </>
        }
        composerToolbar={
          <Show when={chat()?.level}>
            {(level) => (
              <ComposerChip
                label={`Permissions: ${LEVELS.find((known) => known.value === level())?.label ?? level()}`}
                title="How the agent runs, from the chat's next message"
                items={LEVELS}
                value={level()}
                onSelect={(picked) => {
                  if (picked !== level() && (picked === "auto" || picked === "ask")) void props.store.chat.level(picked);
                }}
              />
            )}
          </Show>
        }
        contextBudgets={CONTEXT_BUDGETS[choice().ai]}
        contextBudget={choice().context_budget}
        onContextBudget={(budget) => choose(withBudget(choice(), budget))}
        composerToolbarEnd={
          <AgentPicker
            variant="compact"
            ais={AIS}
            choice={choice()}
            choices={choices()}
            loading={loading()}
            onChoose={choose}
            onNewChat={(ai) => void newChat(ai)}
            onRefresh={() => void list(choice().ai, true)}
          />
        }
        empty={
          <EmptyState
            title="Free up space with the agent"
            actions={
              <div class="t-chat-starter">
                <Button variant="primary" onClick={() => void send(STARTER)}>
                  Clean up with the agent
                </Button>
                <Suggestions label="Or ask" items={SUGGESTED} onPick={(text) => void send(text)} />
              </div>
            }
          >
            The agent looks over the disk and answers with a plan: what's safe to delete because it's rebuilt automatically, and what needs your decision. Nothing goes until you say so.
          </EmptyState>
        }
        renderText={(text) => said(text)}
        renderProposal={(proposal) => (
          <Show when={proposedGroups(proposal().target)} fallback={<Proposal store={props.store} proposal={proposal()} />}>
            <MemoryProposal store={props.store} proposal={proposal()} />
          </Show>
        )}
        actions={{
          send,
          steer,
          stop: () => void props.store.chat.stop(),
          answer: (request, reply) => void props.store.chat.answer(request, reply),
          queueEdit: (id, text) => void props.store.chat.queueEdit(id, text),
          queueRemove: (id) => void props.store.chat.queueRemove(id),
          queueResume: () => void props.store.chat.queueResume(),
        }}
      />
    </aside>
  );
}

/** The agent's suggestion: the items it names, each on its line from `~` with its size, up to
 * three and then a count; Clean these, which asks Prompting Time to confirm cleaning exactly those
 * items; and Add to selection. An item the newest scan doesn't offer, gone or in use since, is said so and left
 * out. */
function Proposal(props: { store: PageStore; proposal: ChatProposal }) {
  const [added, setAdded] = createSignal<number | null>(null);
  const ids = () => proposedIds(props.proposal.target);
  const found = createMemo(() => (ids() ?? []).map((id) => props.store.item(id)).filter((item): item is Item => item !== undefined && offered(item)));
  const missing = () => (ids()?.length ?? 0) - found().length;
  const home = () => props.store.state.view?.scan?.roots[0]?.name;
  /** A clean is under way, so another waits. */
  const cleaning = () => props.store.state.cleaning !== null && props.store.state.cleaning.finished_at === null;
  return (
    <section class="t-proposal" aria-label={props.proposal.title}>
      <h3>{props.proposal.title}</h3>
      <Show when={props.proposal.body}>{(body) => said(body)}</Show>
      <Show when={ids()}>
        <p class="t-quiet">Suggested:</p>
        <ul class="t-proposal-items">
          <For each={found().slice(0, NAMED)}>
            {(item) => (
              <li>
                <code title={item.name}>{middleTruncate(fromHome(item.name, home()), 44)}</code>
                <span>{size(item.private)}</span>
              </li>
            )}
          </For>
        </ul>
        <Show when={found().length > NAMED || missing() > 0}>
          <p class="t-quiet">{[found().length > NAMED ? `and ${found().length - NAMED} more` : "", missing() > 0 ? `${missing()} not offered by the newest scan` : ""].filter(Boolean).join(" · ")}</p>
        </Show>
        <div class="t-proposal-actions">
          <Button variant="primary" disabled={found().length === 0 || found().length > MAX_CLEAN || cleaning()} onClick={() => void props.store.clean(found().map((item) => item.id))}>
            Clean these
          </Button>
          <Button disabled={found().length === 0} onClick={() => setAdded(props.store.addToSelection(found().map((item) => item.id)))}>
            Add to selection
          </Button>
          <Show when={added() !== null}>
            <span class="t-quiet" role="status">
              Checked {added()} {added() === 1 ? "item" : "items"} in the list; Clean there when you're ready.
            </span>
          </Show>
        </div>
      </Show>
    </section>
  );
}

/** The agent's suggestion to free memory: the groups it names, by ID or by a process in one, each
 * with where it works and its memory, up to three and then a count; and Stop these, which asks
 * Prompting Time to confirm stopping, or quitting, exactly those groups. A group that ended, or that Trubbish never stops,
 * is said so and left out. */
function MemoryProposal(props: { store: PageStore; proposal: ChatProposal }) {
  const ids = () => proposedGroups(props.proposal.target) ?? [];
  /** Each ID's group, if it still runs and may be stopped. */
  const named = () => {
    const memory = props.store.state.memory;
    const stopped = stoppedIds(memory?.stopping ?? null);
    return ids().map((id) => {
      const group = proposedGroup(memory?.groups ?? [], id);
      return group !== undefined && group.verdict.is !== "never" && !stopped.includes(group.id) ? group : undefined;
    });
  };
  /** Each group once, though two of its processes, or its ID and a process, name it. */
  const found = () => named().filter((group, at, all): group is MemoryGroup => group !== undefined && all.indexOf(group) === at);
  const missing = () => named().filter((group) => group === undefined).length;
  const busy = () => stopRuns(props.store.state.memory?.stopping ?? null) || props.store.state.memoryAction?.state === "running";
  return (
    <section class="t-proposal" aria-label={props.proposal.title}>
      <h3>{props.proposal.title}</h3>
      <Show when={props.proposal.body}>{(body) => said(body)}</Show>
      <p class="t-quiet">Suggested:</p>
      <ul class="t-proposal-items">
        <For each={found().slice(0, NAMED)}>
          {(group) => (
            <li>
              <code title={group.where ?? group.label}>{middleTruncate([group.label, group.where].filter(Boolean).join(" in "), 44)}</code>
              <span>{size(group.footprint)}</span>
            </li>
          )}
        </For>
      </ul>
      <Show when={found().length > NAMED || missing() > 0}>
        <p class="t-quiet">{[found().length > NAMED ? `and ${found().length - NAMED} more` : "", missing() > 0 ? `${missing()} no longer running or not stoppable` : ""].filter(Boolean).join(" · ")}</p>
      </Show>
      <div class="t-proposal-actions">
        <Button variant="primary" disabled={found().length === 0 || found().length > MAX_CLEAN || busy()} onClick={() => void props.store.stopGroups(found().map((group) => group.id))}>
          Stop these
        </Button>
      </div>
    </section>
  );
}
