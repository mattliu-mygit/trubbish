import { createSignal, For, Show } from "solid-js";
import { Button } from "solid-ditto";
import { AgentChat, type ChatProposal, type ChatState } from "solid-ditto/chat";
import type { Item } from "./api.gen";
import { size } from "./format";
import { offered } from "./Items";
import { proposedIds, type PageStore } from "./store";

/** The chat before the first message: empty, its composer starting one. */
const NONE: ChatState = { format: 1, id: "", status: "idle", items: [], queue: [], queue_held: false };

/** How many suggested items a card names before it gives the rest as a count. */
const NAMED = 3;

/**
 * The chat with Trubbish's agent, beside the page: solid-ditto's AgentChat over eevee-chat's
 * format, every text drawn as text, since the agent's words come from what it read on the disk.
 * The agent's suggestions are cards whose Add to selection checks the items on the page; the card
 * has no Clean button, so the page's one Clean, which Prompting Time confirms, still deletes.
 */
export function Chat(props: { store: PageStore }) {
  const chat = () => props.store.state.chat;
  // After New chat, the panel is empty until the next message starts the new chat.
  const [fresh, setFresh] = createSignal(false);
  const send = (text: string) => {
    if (!fresh()) return void props.store.chat.send(text);
    setFresh(false);
    void props.store.chat.newChat(text);
  };
  const running = () => props.store.state.view?.running ?? true;
  return (
    <aside class="t-chat" aria-labelledby="chat-heading">
      <div class="t-heading">
        <h2 id="chat-heading">Ask Trubbish{chat()?.ai ? ` · ${chat()!.ai}` : ""}</h2>
        <Show when={chat()?.chat_id && !fresh()}>
          <Button onClick={() => setFresh(true)}>New chat</Button>
        </Show>
      </div>
      <Show when={!running()}>
        <p class="t-quiet">Trubbish isn't running, so a message waits until it starts.</p>
      </Show>
      <Show when={props.store.state.chatError}>
        {(error) => (
          <p class="t-error" role="status">
            {error()}
          </p>
        )}
      </Show>
      <AgentChat
        state={fresh() ? NONE : (chat()?.chat ?? NONE)}
        label="Message Trubbish"
        empty={<p class="t-quiet">Ask about the disk, such as "I need 100 GiB: what can go?" The agent reads Trubbish's scans and suggests items; only Clean on the page deletes.</p>}
        renderProposal={(proposal) => <Proposal store={props.store} proposal={proposal()} />}
        actions={{
          send,
          steer: (message) => ("text" in message && fresh() ? send(message.text) : void props.store.chat.steer(message)),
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

/** The agent's suggestion: the items it names, up to three and then a count, and Add to
 * selection. An item the newest scan doesn't offer, gone or in use since, is said so and left
 * out. */
function Proposal(props: { store: PageStore; proposal: ChatProposal }) {
  const [added, setAdded] = createSignal<number | null>(null);
  const ids = () => proposedIds(props.proposal.target);
  const found = () => {
    const items = props.store.state.view?.scan?.items ?? [];
    return (ids() ?? []).map((id) => items.find((item) => item.id === id)).filter((item): item is Item => item !== undefined && offered(item));
  };
  const missing = () => (ids()?.length ?? 0) - found().length;
  return (
    <section class="t-proposal" aria-label={props.proposal.title}>
      <h4>{props.proposal.title}</h4>
      <Show when={props.proposal.body}>
        <p>{props.proposal.body}</p>
      </Show>
      <Show when={ids()}>
        <p class="t-quiet">
          Suggested:{" "}
          <For each={found().slice(0, NAMED)}>
            {(item, index) => (
              <>
                {index() > 0 ? " · " : ""}
                <code>{item.name}</code> {size(item.private)}
              </>
            )}
          </For>
          {found().length > NAMED ? ` · and ${found().length - NAMED} more` : ""}
          {missing() > 0 ? ` · ${missing()} not offered by the newest scan` : ""}
        </p>
        <div class="t-proposal-actions">
          <Button variant="primary" disabled={found().length === 0} onClick={() => setAdded(props.store.addToSelection(found().map((item) => item.id)))}>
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
