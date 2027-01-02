import {SNAPSHOT_VERSIONED_COMMANDS} from './command-policy.gen.mjs';
import {
  applyReviewEvent,
  reconcileReviewHistory,
} from './review.mjs';
import {skillDeliveryNotice} from './skills-settings.mjs';
import {applyUserShellEvent} from './user-shell.mjs';
import {safeToolText} from './tool-text.mjs';
// Presentation only: snapshots and events come from the Rust client protocol.
//
// Execution semantics live in `presentation.mjs` (Contract v1); this module
// only carries the runtime facts the renderer and the conformance test project.
import {
  committedFinalAnswer,
  messageKind,
  toolStatusFromOutcome,
  turnTerminalFromEvent,
  turnAllowsAnswer,
  messageTime,
} from './presentation.mjs';

/** A present history is an authoritative response, including an empty one. */
export function embeddedHistory(snapshot) {
  return Array.isArray(snapshot?.history?.entries) ? snapshot.history.entries : null;
}

/** Whether two model refs name the same route. */
export function sameModel(a, b) {
  return !!a && !!b && a.provider === b.provider && a.model === b.model;
}

/**
 * The model facts one session presents.
 *
 * `configured` is the committed choice the session row names — the picker,
 * the header and the confirmation all read it. `executing` is the model a live
 * turn is actually sending to; it differs from `configured` only while a
 * committed switch waits for the live turn's next model request boundary.
 * Nothing derived from the executing model (context accounting, vision,
 * thinking) may be presented as the configured one, and vice versa.
 */
export function sessionModelState(session) {
  const executing = session?.model ?? null;
  const configured = session?.configured_model ?? executing;
  const running = ['running', 'waiting_user'].includes(session?.status);
  // The runtime's structured state is the authority for a live switch. The
  // two model fields differing alone never means a switch is waiting.
  const switchState = session?.model_switch ?? null;
  const describesConfigured = !!switchState?.model && (!configured || sameModel(switchState.model, configured));
  const waiting = running && describesConfigured && switchState?.state === 'pending';
  const rejected = running && describesConfigured && switchState?.state === 'rejected' ? switchState : null;
  return {executing, configured, waiting, rejected};
}

export function contextModelChanged(previous, next) {
  const before = sessionModelState(previous);
  const after = sessionModelState(next);
  const changed = (a, b) => a !== b && !sameModel(a, b);
  return changed(before.configured, after.configured) || changed(before.executing, after.executing);
}

// Compaction events keep their original from/to meaning. Legacy log entries
// with no event identity keep the old from/to dedupe; events that carry a
// distinct identity stay distinct even when their counts match.
function compactionIdentity(event, entry = null) {
  if (typeof event?.eventIdentity === 'string' && event.eventIdentity) return event.eventIdentity;
  const candidates = [
    ['event', event?.event_id], ['event', event?.eventId], ['event', event?.id],
    ['ordinal', event?.ordinal],
    // A replay assigns its own log index to `seq`; only an event's own seq
    // (live, or captured as eventIdentity before replay) is an identity.
    ...(event?.historyReplay === true ? [] : [['seq', event?.seq]]),
    ['entry', entry?.event_id], ['entry', entry?.eventId], ['entry', entry?.id],
    ['ordinal', entry?.ordinal], ['seq', entry?.seq],
  ];
  for (const [label, value] of candidates) {
    if (typeof value === 'string' && value) return `${label}:${value}`;
    if (typeof value === 'number' && Number.isFinite(value)) return `${label}:${value}`;
  }
  return '';
}

function compactionMessageId(event, identity) {
  const base = `compact-${event.from}-${event.to}`;
  return identity ? `${base}-${encodeURIComponent(identity)}` : base;
}

function compactionSummaryOf(event) {
  for (const key of ['summary', 'summary_text', 'summaryText']) {
    const value = event?.[key];
    if (typeof value === 'string' && value.trim()) return value;
  }
  return null;
}

export function projectSnapshot(snapshot, history = embeddedHistory(snapshot) ?? [], { awaitingHistory = false } = {}) {
  let state = {session:snapshot, messages:[], reviews:[], nextSeq:0, status:snapshot.task_status ?? snapshot.status ?? 'unknown', tools:[], thoughts:[], reasoning:'', reasoningSuperseded:false, approvals:[], clarifications:[], definitionTrust:[], btw:null, activity:'', activityElapsedMs:null, plan:snapshot.plan??null,diff:snapshot.diff??null,diffError:null,streamingMessageId:null,lastTerminal:null,turnErrors:[],turnTerminals:[],turnStartedAt:null,budget:null,deliveryText:null,deliverySeq:null,historyPending:false,reopenedStreamNotice:null};
  // A single projection replays into a private state no caller can observe, so
  // it may reuse its arrays and index lookups in place. `applyEvent` is the
  // same implementation for both modes; this context only tells it when the
  // in-place reuse is safe and where its lookups are.
  let replay = null;
  if (history.length > 0) {
    replay = {messageIndex:new Map(), toolIndex:new Map(), toolIds:new Set(), runningIndices:new Set(), maxBatch:-1, turnMessageStart: 0, turnToolStart: 0, userTurnCount: 0};
    const times = new Map();
    const entryTime = at => {
      if (!times.has(at)) times.set(at, messageTime({time:at}));
      return times.get(at);
    };
    // The durable log is the conversation; the snapshot's `messages` are the
    // ACTIVE MODEL CONTEXT (`/compact` leaves one summary row there). Replaying
    // the runtime's own normalized events through the SAME mapping the live
    // stream uses is what keeps a reopened session's chronology whole.
    let anchor=null;
    let historyTurn = -1;
    for (const [index, entry] of history.entries()) {
      const raw=entry.event ?? entry;
      if(raw.type==='user_message_added')anchor=raw.message.id;
      if(raw.type==='assistant_message_started')anchor=raw.message_id;
      if (entry.turn_start) {
        historyTurn++;
        // A continuation may start with a runtime notice or no user row.
        replay.turnMessageStart = state.messages.length;
        replay.turnToolStart = state.tools.length;
        (state.turnStarts ??= []).push(index);
      }
      const compactionRawIdentity=raw.type==='context_compacted'?compactionIdentity(raw,entry):'';
      const event={...raw,seq:index,historyReplay:true,historyTurn:historyTurn < 0 ? undefined : historyTurn};
      if(compactionRawIdentity)event.eventIdentity=compactionRawIdentity;
      if(raw.type==='reasoning_started'||raw.type==='reasoning_delta'||raw.type==='reasoning_completed')state=applyEventWithReplay(state,event,replay);
      else state=applyEventWithReplay(state,{...event,anchor},replay);
      // The durable record supplies wall time; replay itself has no clock.
      if (['user_message_added','assistant_message_started','assistant_message_completed'].includes(raw.type)) {
        const id = raw.type === 'user_message_added' ? raw.message.id : raw.message_id;
        const message = replay.messageIndex.get(id);
        const time = entryTime(entry.at);
        if (message && time) message.time = time;
      }
      if (raw.type === 'context_compacted') {
        const message = replay.messageIndex.get(compactionMessageId(raw, compactionRawIdentity));
        const time = entryTime(entry.at);
        if (message && time && !message.time) message.time = time;
      }
    }
  } else if (awaitingHistory) {
    // The snapshot has no embedded history yet and the durable query is in
    // flight. Its `messages` are raw persisted context rows (a resumed reply
    // is split across them), not a transcript projection; painting them as a
    // placeholder would briefly duplicate the answer once the query answers.
    state.historyPending = true;
  } else {
    // No durable turn: the snapshot is all there is (a brand-new session).
    // These rows are a snapshot's ACTIVE MODEL CONTEXT, not a transcript; a
    // later durable replay replaces them, so they are marked as placeholders.
    state.messages = structuredClone(snapshot.messages ?? []).map((message,index)=>({...message,seq:index,snapshotContext:true}));
    state.nextSeq = state.messages.length;
  }
  // Replay stamps every entry with its log index, but only thoughts advance
  // `nextSeq`. Without this reset the FIRST live event after a replay would be
  // numbered 0 again: it would fall into the previous turn's bucket, and that
  // turn's answer would claim the new turn's file changes as its own.
  if (history.length > 0) {
    let replayed = history.length;
    for (const message of state.messages) replayed = Math.max(replayed, (message.seq ?? -1) + 1);
    for (const tool of state.tools) replayed = Math.max(replayed, (tool.seq ?? -1) + 1);
    state.nextSeq = Math.max(state.nextSeq, replayed);
    // A replay has no wall clock. The durable log does carry each turn's own
    // elapsed, so the receipt keeps the runtime's measurement and omits the
    // clock instead of inventing one from the moment the client replayed it.
    const terminals = history.filter(entry => terminalEvents.has((entry.event ?? entry).type));
    state.turnTerminals = (state.turnTerminals ?? []).map((terminal, index) => ({
      ...terminal,
      at: null,
      endedHm: null,
      elapsedMs: Number.isFinite(terminals[index]?.turn_elapsed_ms) ? terminals[index].turn_elapsed_ms : null,
    }));
    state.turnStartedAt = null;
  }
  // Replayed history events carry no terminal classification. The runtime's
  // snapshot is the authority on whether the newest declaration is active or
  // history, so a completed plan is never resurrected as active work here.
  if (snapshot.plan) state.plan = snapshot.plan;
  for (const tool of snapshot.active_tools ?? []) state = applyEventWithReplay(state,{type:'tool_call_started',...tool,id:tool.id ?? tool.call_id,name:tool.name,arguments:tool.arguments,snapshotContext:true},replay);
  // The durable history's turn terminal is the runtime's own fact: without it a
  // reopened turn could not tell an answer from interim narration (Contract §I9).
  let terminalEntry = null;
  for (let i = history.length - 1; i >= 0; i -= 1) {
    if (terminalEvents.has((history[i].event ?? history[i]).type)) { terminalEntry = history[i]; break; }
  }
  const terminal = terminalEntry?.event?.type;
  if (terminal) state = {...state, lastTerminal: turnTerminalFromEvent(terminal, replay ? state.messages.slice(replay.turnMessageStart) : state.messages, replay ? state.tools.slice(replay.turnToolStart) : state.tools)};
  // Durable goal recaps are part of a reopened session too. The history replay
  // does not carry them (a recap is a runtime projection over a checkpoint,
  // not an engine event), so the snapshot's own list is merged here. Event
  // history has no message ordinals to interleave by, so the recaps land after
  // the replayed messages in durable order: never dropped, and never placed
  // inside a turn they do not belong to.
  if (Array.isArray(snapshot.recaps) && snapshot.recaps.length) {
    const messages = [...state.messages];
    let seq = state.nextSeq;
    for (const recap of [...snapshot.recaps].sort((a,b)=>String(a?.created_at??'').localeCompare(String(b?.created_at??'')))) {
      if (!recap || typeof recap !== 'object') continue;
      const id = `recap-${recap.checkpoint_id}`;
      if (messages.some(message => message.id === id)) continue;
      messages.push({id, role:'user', kind:'runtime_notice', noticeKind:'goal_recap', recap, text: recap.display_summary || '目标回顾', seq: seq++});
    }
    state = {...state, messages, nextSeq: seq};
  }

  state.approvals = (snapshot.pending_interactions ?? []).filter(i=>i.type==='approval').map(i=>i.request);
  state.clarifications = (snapshot.pending_interactions ?? []).filter(i=>i.type==='clarification').map(i=>i.request);
  // Definition trust is a third live waiter, not an approval: it answers
  // "may this exact instruction content enter control context". A snapshot
  // only carries requests whose runtime waiter is still alive.
  state.definitionTrust = (snapshot.pending_interactions ?? []).filter(i=>i.type==='definition_trust').map(i=>i.request);
  // A reopened running session whose durable log ends inside an assistant
  // stream may be missing the fragments the runtime had not persisted yet.
  // This is a possibility, not a proven loss, and live events clear it.
  if (history.length > 0 && ['running', 'waiting_user'].includes(state.status) && state.streamingMessageId) {
    state.reopenedStreamNotice = { messageId: state.streamingMessageId };
  }
  return state;
}
/** The message a process row belongs to: the newest one when the row began. */
function lastMessageId(messages){return messages&&messages.length?messages[messages.length-1].id:null;}

const toolEvents = new Set(['tool_call_started','tool_call_completed','tool_call_output','tool_call_images','tool_task_outcome']);

// Presentation keys are local to a projection. The original id remains the
// only identity accepted by the protocol and is never replaced on the wire.
function toolIdentity(callId, used) {
  let id = callId;
  let occurrence = 1;
  while (used.has(id)) id = JSON.stringify([callId, ++occurrence]);
  return id === callId ? {id} : {id, callId};
}

function applyToolEvent(state, event, replay) {
  if (!toolEvents.has(event.type)) return {...state};
  const inPlace = replay != null;
  const tools = inPlace ? state.tools : state.tools.slice();
  let nextSeq = state.nextSeq ?? 0;
  const turnScope = event.historyTurn ?? state.turnTerminals?.length ?? 0;
  const index = inPlace ? (replay.toolIndex.get(event.id) ?? -1)
    : tools.findLastIndex(t => (t.callId ?? t.id) === event.id);
  const prior = tools[index];
  // A protocol id may be reused by another turn or a later model step.
  // Only a new start with a distinct scope creates another presentation row.
  const reuse = event.type === 'tool_call_started' && prior && !event.snapshotContext
    && (prior.turnScope !== turnScope ||
      (prior.status !== 'running' && prior.modelStep != null && event.model_step > prior.modelStep));
  let tool;
  let toolIdx = index;
  if (!prior || reuse) {
    const takenId = inPlace ? replay.toolIds.has(event.id) : tools.some(t => t.id === event.id);
    const identity = reuse || takenId
      ? toolIdentity(event.id, inPlace ? replay.toolIds : new Set(tools.map(row => row.id))) : {id:event.id};
    tool = {...identity, turnScope,
      seq:event.seq ?? nextSeq++, name:'工具', arguments:'', status:'unknown', preview:'',
      appliedDiff:null, parallel:false, modelStep:null, answerEffect:'work', batch:null,
      anchor:'anchor' in event ? event.anchor : state.messages?.at(-1)?.id,
      ...(event.snapshotContext ? {snapshotContext:true} : {live:true})};
    tools.push(tool);
    toolIdx = tools.length - 1;
    if (inPlace) {
      replay.toolIds.add(tool.id);
      // Last row for a protocol id wins, matching findLastIndex.
      replay.toolIndex.set(tool.callId ?? tool.id, tools.length - 1);
    }
  } else {
    tool = tools[index] = {...prior};
  }

  if (event.type === 'tool_call_started') {
    if (!tool.started) {
      tool.started = true;
      tool.name = event.name;
      tool.arguments = event.arguments;
      tool.parallel = !!event.parallel;
      tool.modelStep = event.model_step ?? null;
      tool.answerEffect = event.answer_effect ?? 'work';
      if (!tool.completed) {
        // A parallel batch requires observed overlap, not just adjacent rows.
        if (event.parallel) {
          if (inPlace) {
            const inFlightIdx = [];
            for (const i of replay.runningIndices) {
              if (tools[i]?.status === 'running' && tools[i]?.parallel) inFlightIdx.push(i);
            }
            if (inFlightIdx.length > 0) {
              const existingBatch = inFlightIdx.map(i => tools[i].batch).find(b => b != null);
              tool.batch = existingBatch ?? (replay.maxBatch + 1);
              if (tool.batch > replay.maxBatch) replay.maxBatch = tool.batch;
              for (const i of inFlightIdx) tools[i] = {...tools[i], batch: tool.batch};
            }
          } else {
            const inFlight = tools.filter(t => t.status === 'running' && t.parallel);
            if (inFlight.length > 0) {
              tool.batch = inFlight.find(t => t.batch != null)?.batch ?? Math.max(-1,...tools.map(t=>t.batch??-1)) + 1;
              for (const [i, t] of tools.entries()) {
                if (t.status === 'running' && t.parallel) tools[i] = {...t, batch:tool.batch};
              }
            }
          }
        }
        tool.status = 'running';
        if (inPlace) replay.runningIndices.add(toolIdx);
        tool.preview = event.output_tail ?? tool.preview;
      }
    }
  } else if (event.type === 'tool_task_outcome') {
    tool.taskOutcome = event.outcome;
  } else if (event.type === 'tool_call_images') {
    tool.images = Array.isArray(event.images) ? event.images.map(image=>({...image})) : [];
    tool.imagesError = event.error ?? null;
  } else if (!tool.completed) {
    delete tool.snapshotContext;
    tool.live = true;
    if (event.type === 'tool_call_completed') {
      Object.assign(tool, {completed:true, status:toolStatusFromOutcome(event.ok, event.stop, tool.taskOutcome),
        preview:event.preview, exit_code:event.exit_code, appliedDiff:event.applied_diff ?? null,
        durationMs:event.duration_ms});
      if (inPlace) replay.runningIndices.delete(toolIdx);
      return {...state,tools,nextSeq,activity:'',activityElapsedMs:null};
    }
    // A transient chunk can never overwrite or extend a completed preview.
    tool.preview = (tool.preview + event.chunk).slice(-16000);
  }
  return {...state,tools,nextSeq};
}
/**
 * A durable-history replay replaces the conversation up to the query. Live
 * events that arrived while that query was in flight are not in the replay and
 * must survive it; events it already contains must not be applied twice.
 *
 * The replay owns every fact it carries. A live row is appended only when its
 * identity is absent, or adopted when it has advanced a tool past the replay
 * (running -> terminal). New rows are numbered after the replay, preserving
 * their live arrival order.
 */
export function mergeRestoredConversation(restored, live) {
  const seqMax = entries => entries.reduce((max, entry) => Math.max(max, (entry.seq ?? -1) + 1), 0);
  const floor = Math.max(restored.nextSeq ?? 0, seqMax(restored.messages), seqMax(restored.tools));
  let nextSeq = Math.max(restored.nextSeq ?? 0, live.nextSeq ?? 0, floor);
  // Replay numbers every event, whereas live sequence numbers count only
  // visible entries. Append unmatched rows in their shared arrival order.
  const adopted = [];
  const adopt = entry => {
    const copy = {...entry};
    adopted.push(copy);
    return copy;
  };
  const liveMessages = live.messages ?? [];
  const liveMessageById = new Map(liveMessages.map(message => [message.id, message]));
  const matched = new Map();
  for (const message of restored.messages) if (liveMessageById.has(message.id)) matched.set(message.id, message.id);
  // Durable history re-creates user message ids on replay, so an id-only match
  // would append every user line a second time. Match unmatched restored rows
  // against the next unmatched live row with the same role and text. While
  // the first history query is pending, live rows are a suffix, so repeated
  // prompts must match from the most recent occurrence backwards.
  const candidates = live.historyPending ? [...liveMessages].reverse() : liveMessages;
  const replay = live.historyPending ? [...restored.messages].reverse() : restored.messages;
  function sameMessage(candidate, message) {
    if (candidate.role !== message.role || (candidate.kind ?? null) !== (message.kind ?? null)) return false;
    // A durable partial carries the runtime's interruption note that the live
    // row never saw, while a live stream can hold a prefix of the durable text.
    // Assistant identity is therefore prefix-equivalence in either direction;
    // empty placeholders never match.
    const liveText = String(candidate.text ?? '');
    const restoredText = String(message.text ?? '');
    return liveText === restoredText
      || (message.role === 'assistant' && liveText !== '' && restoredText !== ''
        && (liveText.startsWith(restoredText) || restoredText.startsWith(liveText)
          || restoredText.endsWith(liveText)));
  }
  let cursor = 0;
  for (const message of replay) {
    if (liveMessageById.has(message.id)) continue;
    for (let i = cursor; i < candidates.length; i++) {
      const candidate = candidates[i];
      if (matched.has(candidate.id) || candidate.snapshotContext) continue;
      if (sameMessage(candidate, message)) {
        matched.set(candidate.id, message.id);
        cursor = i + 1;
        break;
      }
      // A pending tail can already include new messages beyond replay.
      // Live-only notices must not block the next durable assistant reply.
      if (!live.historyPending && candidate.kind !== 'runtime_notice') break;
    }
    if (cursor === candidates.length) break;
  }
  // A terminal refresh can beat the first history response. Active context
  // omits tool calls, so its row numbers would move the answer before its
  // tools. Preserve the observed order for a known context prefix, while
  // accepting longer replies and new rows from another client.
  if (live.turnTerminals?.length && !live.historyPending && !restored.tools.length
      && matched.size && restored.messages.every(message => message.snapshotContext)) {
    const prefix = new Map(restored.messages.slice(0, matched.size).map(message => [message.id, message]));
    if ([...matched.values()].every(id => prefix.has(id))) {
      const messages = liveMessages.filter(message => !message.snapshotContext || matched.has(message.id)).map(message => {
        const update = prefix.get(matched.get(message.id));
        return (update?.text?.length ?? 0) > (message.text?.length ?? 0) ? { ...message, text: update.text } : message;
      });
      let seq = Math.ceil(Math.max(live.nextSeq ?? 0, seqMax(messages), seqMax(live.tools), seqMax(live.turnTerminals)));
      for (const row of restored.messages.slice(matched.size)) messages.push({ ...row, seq: seq++ });
      return { ...live, messages, nextSeq: seq, historyPending: false };
    }
  }
  const messages = restored.messages.map(message => {
    const current = liveMessageById.get(message.id);
    if (!current) return message;
    // A stream that continued after the replay keeps the newer text, at the
    // position the durable log already gave it.
    if ((current.text?.length ?? 0) > (message.text?.length ?? 0) || (current.final && !message.final)) {
      return { ...message, ...current, seq: message.seq };
    }
    return message;
  });
  // Only a state that has no durable transcript yet keeps its snapshot rows;
  // once history arrives, a snapshot's ACTIVE CONTEXT is not a transcript.
  const keepSnapshotMessages = restored.messages.length === 0;
  for (const message of liveMessages
    .filter(item => !matched.has(item.id) && (keepSnapshotMessages || !item.snapshotContext))
    .sort((a, b) => (a.seq ?? 0) - (b.seq ?? 0))) {
    messages.push(adopt(message));
  }
  // A live tail received while loading history starts numbering at zero.
  // Match each occurrence once, newest first, using protocol facts instead
  // of a local row key that can point at a different invocation after replay.
  const byCall = new Map();
  const usedIds = new Set();
  for (const row of restored.tools) {
    const key = row.callId ?? row.id;
    if (!byCall.has(key)) byCall.set(key, []);
    byCall.get(key).push(row);
    usedIds.add(row.id);
  }
  const paired = new Map();
  const added = [];
  function matchingCall(current, scope) {
    const anchor = matched.get(current.anchor);
    // Anchors help locate a pending suffix, but can change or disappear
    // during replay. Within an aligned turn, protocol identity takes priority.
    return byCall.get(current.callId ?? current.id)?.findLast(row => !paired.has(row)
      && (scope == null || row.turnScope === scope)
      && (scope != null || !row.anchor || !liveMessageById.has(current.anchor) || row.anchor === anchor)
      && (row.modelStep == null || current.modelStep == null || row.modelStep === current.modelStep)
      && (!row.started || !current.started || row.name === current.name));
  }
  let offset = 0;
  if (live.historyPending && live.tools.length) {
    // First align the live suffix to the latest overlapping invocation.
    // If replay predates the entire suffix, it follows all settled turns.
    offset = restored.turnTerminals.length;
    for (const current of live.tools) {
      const overlap = matchingCall(current);
      if (!overlap) continue;
      offset = Math.max(0, overlap.turnScope - current.turnScope);
      break;
    }
  }
  for (const current of [...live.tools].reverse()) {
    const scope = current.turnScope + offset;
    const previous = matchingCall(current, scope);
    if (previous) paired.set(previous, current);
    else if (!current.snapshotContext || !restored.tools.length) {
      added.push({...current, turnScope:scope, anchor:matched.get(current.anchor) ?? current.anchor});
    }
  }
  const terminalRank = row => row.completed ? 2 : row.status === 'running' ? 0 : 1;
  const tools = restored.tools.map(row => {
    const current = paired.get(row);
    if (!current) return row;
    const merged = {...row};
    if (terminalRank(current) > terminalRank(row)) {
      for (const key of ['completed','status','preview','exit_code','appliedDiff','durationMs','taskOutcome']) {
        if (Object.hasOwn(current, key)) merged[key] = current[key];
      }
    }
    if (row.images === undefined && current.images !== undefined) {
      merged.images = current.images;
      merged.imagesError = current.imagesError;
    }
    return merged;
  });
  for (const row of added.reverse()) {
    const identity = toolIdentity(row.callId ?? row.id, usedIds);
    usedIds.add(identity.id);
    tools.push(adopt({...row, ...identity}));
  }
  const thoughtIds = new Set(restored.thoughts.map(thought => thought.id));
  const thoughts = [...restored.thoughts];
  for (const thought of (live.thoughts ?? []).filter(item => !thoughtIds.has(item.id))) {
    thoughts.push(adopt(thought));
  }
  // Review cards are durable facts with their own ids. The replay places them
  // where they belong; a live card the replay did not carry (a review that
  // started or settled while the query was in flight) is appended once. A
  // live PROGRESS snapshot never replaces a durable terminal.
  const liveReviews = new Map((live.reviews ?? []).map(review => [review.id, review]));
  const reviews = (restored.reviews ?? []).map(review => {
    const current = liveReviews.get(review.id);
    if (!current) return review;
    const settled = current.summary && ['completed', 'incomplete', 'cancelled', 'failed'].includes(current.summary.status);
    return settled && !review.report && current.report
      ? { ...review, summary: current.summary, report: current.report }
      : { ...review, live: review.live ?? current.live };
  });
  const restoredReviewIds = new Set((restored.reviews ?? []).map(review => review.id));
  for (const review of (live.reviews ?? [])
    .filter(item => !restoredReviewIds.has(item.id))
    .sort((a, b) => (a.seq ?? 0) - (b.seq ?? 0))) {
    reviews.push(adopt(review));
  }
  const turnTerminals = [...restored.turnTerminals];
  for (const terminal of (live.turnTerminals ?? []).slice(Math.max(0, turnTerminals.length - offset))) {
    turnTerminals.push(adopt(terminal));
  }
  const errorIds = new Set(restored.turnErrors.map(error => error.id));
  const errorKey = error => `${error.turn ?? ''}\u0000${error.text ?? ''}`;
  const errorKeys = new Set(restored.turnErrors.map(errorKey));
  const liveErrors = new Map((live.turnErrors ?? []).map(error => [errorKey(error), error]));
  const turnErrors = restored.turnErrors.map(error => {
    const current = liveErrors.get(errorKey(error));
    if (!current) return error;
    // The replay owns the durable row, but a still-live failure for the
    // current turn keeps its alert state and any structured facts the durable
    // event did not repeat. Historical replay never revives actions.
    return {
      ...error,
      ...(current.live === true ? { live: true } : {}),
      ...(error.category == null && current.category != null ? { category: current.category } : {}),
      ...(error.retryability == null && current.retryability != null ? { retryability: current.retryability } : {}),
      ...(error.delivery == null && current.delivery != null ? { delivery: current.delivery } : {}),
      ...(error.source == null && current.source != null ? { source: current.source } : {}),
      ...(error.provider == null && current.provider != null ? { provider: current.provider } : {}),
      ...(error.model == null && current.model != null ? { model: current.model } : {}),
      ...(error.providerCode == null && current.providerCode != null ? { providerCode: current.providerCode } : {}),
      ...(error.requestId == null && current.requestId != null ? { requestId: current.requestId } : {}),
      ...(error.status == null && current.status != null ? { status: current.status } : {}),
      ...(error.retries == null && current.retries != null ? { retries: current.retries } : {}),
      ...(error.transportFault == null && current.transportFault != null ? { transportFault: current.transportFault } : {}),
    };
  });
  for (const error of live.turnErrors ?? []) {
    // The replay assigns its own seq-derived id to the same durable failure.
    // The turn ordinal plus the message text is the stable identity; merging
    // by id alone rendered the error twice after the terminal reload.
    if (errorIds.has(error.id) || errorKeys.has(errorKey(error))) continue;
    turnErrors.push(adopt(error));
  }
  let cursorSeq = floor;
  for (const row of adopted.sort((a,b) => (a.seq ?? 0) - (b.seq ?? 0))) {
    row.seq = Math.max(cursorSeq, row.seq ?? 0);
    cursorSeq = row.seq + 1;
  }
  nextSeq = Math.max(nextSeq, Math.ceil(cursorSeq));
  // A reopen notice from replay survives only while the live state has not
  // received newer stream text or a newer terminal for the same turn.
  const reopened = restored.reopenedStreamNotice ?? null;
  const restoredStream = reopened ? (restored.messages ?? []).find(message => message.id === reopened.messageId) : null;
  const liveStream = reopened ? (live.messages ?? []).find(message => message.id === reopened.messageId) : null;
  const streamAdvanced = !!reopened && (
    (live.turnTerminals?.length ?? 0) > (restored.turnTerminals?.length ?? 0)
    || liveStream?.final === true
    || String(liveStream?.text ?? '').length > String(restoredStream?.text ?? '').length
    // A live state already streaming that message (without its own reopen
    // notice) has the fragments itself, so the replay hint must not reappear.
    || (live.streamingMessageId === reopened.messageId && live.reopenedStreamNotice == null)
  );
  return {
    ...live,
    // Authoritative history ends (or starts) the pending window; a replay that
    // answered the query always owns this flag over the prior state.
    historyPending: restored.historyPending ?? false,
    reopenedStreamNotice: reopened && !streamAdvanced ? reopened : null,
    deliveryText: live.deliveryText ?? restored.deliveryText ?? null,
    deliverySeq: live.deliverySeq ?? restored.deliverySeq ?? null,
    messages,
    tools,
    thoughts,
    reviews,
    turnTerminals,
    turnStarts: restored.turnStarts ?? live.turnStarts,
    turnErrors,
    nextSeq,
    lastTerminal: turnTerminals.length > restored.turnTerminals.length
      ? live.lastTerminal ?? restored.lastTerminal
      : restored.lastTerminal ?? live.lastTerminal,
  };
}
// Message lookups inside `applyEvent`. A private replay owns its rows, keeps
// them unique by id and may reuse the array in place, so an id index answers
// the same questions as the linear scans public calls still perform.
function hasMessage(replay, messages, id) {
  return replay ? replay.messageIndex.has(id) : messages.some(message => message.id === id);
}
function findMessage(replay, messages, id) {
  return replay ? replay.messageIndex.get(id) : messages.find(message => message.id === id);
}
function pushMessage(replay, messages, message) {
  messages.push(message);
  if (replay) {
    replay.messageIndex.set(message.id, message);
    if (message.role === 'user') replay.userTurnCount += 1;
  }
}
// Private core shared by the public two-argument `applyEvent` and the replay
// in projectSnapshot. `replay` is non-null only for a projection that owns its
// rows and has indexes prepared, so it may reuse arrays in place.
function applyEventWithReplay(state,event,replay) {
  // Any live event means the stream is no longer only a reopen replay; the
  // cautious missing-fragment notice must not linger as if still stale.
  if (state.reopenedStreamNotice && event && event.historyReplay !== true) {
    state = {...state, reopenedStreamNotice: null};
  }
  // Review cards are their own conversation entries, keyed by the runtime's
  // durable review id. They are not turns, messages or tools, so they take
  // their own branch before the transcript mapping below.
  if(typeof event?.type==='string'&&event.type.startsWith('review_'))return event.type==='review_history_loaded'?reconcileReviewHistory(state,event):(applyReviewEvent(state,event)??state);
  // A user shell is the person's direct execution, not a turn or a tool call.
  // Its durable started/exited facts and transient output fold into the
  // snapshot's own `user_shells` rows; terminal bytes are handled by the
  // attached terminal view, never by the transcript projection.
  if(typeof event?.type==='string'&&event.type.startsWith('user_shell_'))return applyUserShellEvent(state,event);
  if(['diff_updated','diff_failed'].includes(event.type)&&event.query_id&&(state.diffQuery?.id!==event.query_id||!['pending','unknown'].includes(state.diffQuery.status)))return state;
  let next=applyToolEvent(state,event,replay);
  if(event.type==='turn_usage') next.pendingTurnUsage=event.usage;
  // Public calls clone every message row so the previous state stays intact.
  // The private replay state has no other owner, so its rows are reused.
  next.messages=replay?state.messages:state.messages.map(m=>({...m}));
  // Arrival order is the fact the Execution Presentation Contract groups by, so
  // every message and tool carries the same monotonic stamp.
  if (event.type==='user_message_added' && !hasMessage(replay,next.messages,event.message.id)) {
    pushMessage(replay,next.messages,{...event.message,seq:event.seq??next.nextSeq++,live:true});
    // Match projectTurn: a runtime notice must not cut off the current answer.
    if (replay && messageKind(event.message) === 'user') {
      replay.turnMessageStart = next.messages.length - 1;
      replay.turnToolStart = next.tools.length;
    }
  }
  else if (event.type==='user_message_added') {const existing=findMessage(replay,next.messages,event.message.id);delete existing.snapshotContext;existing.live=true;}
  if (event.type==='assistant_message_started' && !hasMessage(replay,next.messages,event.message_id)) pushMessage(replay,next.messages,{id:event.message_id,role:'assistant',text:'',seq:event.seq??next.nextSeq++,live:true});
  else if (event.type==='assistant_message_started') {const existing=findMessage(replay,next.messages,event.message_id);delete existing.snapshotContext;existing.live=true;}
  if (event.type==='assistant_text_delta') {
    let message=findMessage(replay,next.messages,event.message_id);
    if (!message) {message={id:event.message_id,role:'assistant',text:'',seq:event.seq??next.nextSeq++,live:true};pushMessage(replay,next.messages,message);}
    delete message.snapshotContext;message.live=true;
    message.text+=event.delta;
  }
  if(event.type==='assistant_message_started'||event.type==='assistant_text_delta')next.streamingMessageId=event.message_id;
  if(event.type==='assistant_message_completed'&&state.streamingMessageId===event.message_id)next.streamingMessageId=null;
  if(terminalEvents.has(event.type)||event.type==='assistant_attempt_reset')next.streamingMessageId=null;
  if(event.type==='plan_updated') next.plan=event.plan?{...event.plan,state:'active'}:null;
  if(event.type==='delivery_committed'){
    // The runtime names the block that IS the answer, by exact trimmed
    // equality. Durable: a replay carries the same fact.
    next.deliveryText=String(event.text??'');
    next.deliverySeq=event.seq??next.nextSeq;
  }
  if(event.type==='turn_failed'){
    const failure=event.failure&&typeof event.failure==='object'?event.failure:null;
    const text=failure ? failure.summary??null : event.error??null;
    const detail=failure?.detail??null;
    const anchor=event.anchor??[...next.messages].reverse().find(message=>message.role==='user')?.id??null;
    const seq=event.seq??next.nextSeq++;
    // A stable turn identity: the count of user messages consumed so far is
    // the same live and in a replay, so the merge below can recognise the
    // same error even though the synthetic seq/id differ.
    const turn=replay?replay.userTurnCount:next.messages.filter(message=>message.role==='user').length;
    next.turnErrors=[...(state.turnErrors??[]),{
      id:`turn-error-${seq}`,text,detail,anchor,turn,seq,live:!event.historyReplay,
      // Project the structured product failure onto the row: the renderer
      // chooses copy and actions from these fields, never from error text.
      category:typeof failure?.category==='string'?failure.category:null,
      retryability:typeof failure?.retryability==='string'?failure.retryability:null,
      delivery:failure?.delivery&&typeof failure.delivery==='object'?{...failure.delivery}:null,
      source:typeof failure?.source==='string'?failure.source:null,
      provider:typeof failure?.provider==='string'?failure.provider:null,
      model:typeof failure?.model==='string'?failure.model:null,
      providerCode:typeof failure?.provider_code==='string'?failure.provider_code:null,
      requestId:typeof failure?.request_id==='string'?failure.request_id:null,
      status:Number.isFinite(failure?.status)?failure.status:null,
      retries:Number.isFinite(failure?.retries)?failure.retries:null,
      transportFault:failure?.transport_fault??null,
    }];
  }
  if(event.type==='context_compacted'){
    // The semantic transcript keeps this runtime-authored context fact as a
    // lightweight marker. Its id separates genuinely distinct compactions by
    // event identity while legacy no-identity events keep from/to dedupe.
    const seq=event.seq??next.nextSeq++;
    const identity=compactionIdentity(event)||(event.historyReplay?'':`live-seq:${seq}`);
    const id=compactionMessageId(event,identity);
    if(!hasMessage(replay,next.messages,id))pushMessage(replay,next.messages,{id,role:'user',kind:'runtime_notice',noticeKind:'compaction',text:`上下文已压缩 ${event.from} → ${event.to} 条`,from:event.from??null,to:event.to??null,summary:compactionSummaryOf(event),eventIdentity:identity||null,seq});
  }
  if(event.type==='skill_delivery'){
    // The runtime emits this only when a turn's Skill selection needs saying:
    // an explicit `/name` loaded, a selection was refused, or delivery was
    // blocked. The row is a runtime fact, not the model's text, and the
    // engine's own event is what a reopened session replays.
    const text=skillDeliveryNotice(event.delivery);
    if(text){
      const seq=event.seq??next.nextSeq++;
      const id=`skill-delivery-${seq}`;
      if(!hasMessage(replay,next.messages,id)) pushMessage(replay,next.messages,{id,role:'user',kind:'runtime_notice',noticeKind:'skill_delivery',text,seq});
    }
  }
  if(event.type==='btw_started') next.btw={question:event.question??'',text:'',status:'running',error:null,tools:[]};
  if(event.type==='btw_text_delta'){if(!next.btw)next.btw={question:'',text:'',status:'running',error:null,tools:[]};next.btw={...next.btw,text:next.btw.text+event.delta};}
  if(event.type==='btw_completed'&&next.btw) next.btw={...next.btw,status:'completed'};
  if(event.type==='btw_cancelled'&&next.btw) next.btw={...next.btw,status:'cancelled'};
  if(event.type==='btw_failed') next.btw={...(next.btw??{question:'',text:''}),status:'failed',error:event.error??'侧边提问失败'};
  if(event.type==='btw_tool_started'&&next.btw) next.btw={...next.btw,tools:[...next.btw.tools,{id:event.call_id,tool:event.tool,status:'running'}]};
  if(event.type==='btw_tool_finished'&&next.btw) next.btw={...next.btw,tools:next.btw.tools.map(tool=>tool.id===event.call_id?{...tool,status:event.is_error?'failed':'completed',elapsedMs:event.elapsed_ms}:tool)};
  // A goal recap is a durable runtime fact with a runtime-rendered summary. It
  // is not the person's words, so it reopens as a runtime notice. The full
  // projection travels with the row: the summary alone drops the completed
  // steps and the runtime's stop reason the checkpoint already carries.
  if(event.type==='goal_recap_created'&&event.recap){
    const recap=event.recap;const id=`recap-${recap.checkpoint_id}`;
    if(!hasMessage(replay,next.messages,id))pushMessage(replay,next.messages,{id,role:'user',kind:'runtime_notice',noticeKind:'goal_recap',recap,text:recap.display_summary||'目标回顾',seq:event.seq??next.nextSeq++});
  }
  if(event.type==='diff_updated'){next.diff=event.diff;next.diffError=null;if(event.query_id)next.diffQuery={id:event.query_id,status:'confirmed',error:null};}
  if(event.type==='diff_failed'){next.diff=null;next.diffError=event.message;if(event.query_id)next.diffQuery={id:event.query_id,status:'failed',error:event.message};}
  if(event.type==='assistant_attempt_reset') {
    next.messages=next.messages.filter(m=>m.id!==event.message_id);
    // Replayed rows are unique by id, so dropping the removed id keeps the
    // index aligned with the filtered array.
    if(replay)replay.messageIndex.delete(event.message_id);
  }
  if (event.type==='approval_requested') next.approvals=[...state.approvals.filter(a=>a.id!==event.request.id),event.request];
  if (event.type==='approval_resolved') next.approvals=state.approvals.filter(a=>a.id!==event.id);
  if (event.type==='clarification_requested') next.clarifications=[...state.clarifications.filter(a=>a.id!==event.request.id),event.request];
  if (event.type==='clarification_resolved') next.clarifications=state.clarifications.filter(a=>a.id!==event.id);
  if (event.type==='definition_trust_requested') {
    next.definitionTrust=[...(state.definitionTrust??[]).filter(r=>r.id!==event.request.id),event.request];
  }
  if (event.type==='definition_trust_resolved') {
    next.definitionTrust=(state.definitionTrust??[]).filter(r=>r.id!==event.id);
  }
  // Another client may resolve the last waiter on a running turn restored
  // from a snapshot. A duplicate resolution cannot revive settled work.
  if (state.status === 'waiting_user' && state.session?.status === 'running'
      && (next.approvals.length < state.approvals.length || next.clarifications.length < state.clarifications.length
        || next.definitionTrust?.length < state.definitionTrust?.length)
      && !next.approvals.length && !next.clarifications.length && !next.definitionTrust?.length) {
    next.status = 'running';
  }
  if (event.type==='agent_activity' || event.type==='command_progress') {
    next.activity=safeToolText(event.label);
    next.activityElapsedMs=event.type==='command_progress'&&Number.isFinite(event.elapsed_ms)?event.elapsed_ms:null;
  }
  // Reasoning is never assistant prose. A running segment is the live Thinking
  // row; `reasoning_completed` freezes it into a folded Thought with the
  // runtime's own duration. Taking a tool action ends the segment, exactly as
  // the reference does, and the next delta opens a new one.
  next.thoughts=next.thoughts??[];
  next.reasoning=next.reasoning??'';
  if(event.type==='reasoning_delta'){
    if(state.reasoningSuperseded||(next.reasoning||'')===''){next.reasoning='';next.reasoningSuperseded=false;next.reasoningSeq=event.seq??next.nextSeq++;}
    next.reasoning+=event.delta;
  }
  if(event.type==='reasoning_started'){if(state.reasoningSuperseded){next.reasoning='';next.reasoningSuperseded=false;}next.reasoningSeq=event.seq??next.nextSeq++;}
  if(event.type==='reasoning_completed'){
    const text=(next.reasoning||'').trim();
    if(text!=='')next.thoughts=[...next.thoughts,{id:`th-${next.nextSeq++}`,text,elapsedMs:event.elapsed_ms,anchor:lastMessageId(next.messages),seq:next.reasoningSeq??next.nextSeq}];
    next.reasoningSeq=null;
    next.reasoning='';next.reasoningSuperseded=false;
  }
  if(event.type==='tool_call_started'||event.type==='assistant_message_started'||event.type==='assistant_text_delta'){
    next.activity='';
    next.activityElapsedMs=null;
  }
  if(event.type==='tool_call_started'||event.type==='assistant_message_started'){
    // An action ends the reasoning segment. A segment the runtime never
    // completed is INTERRUPTED — kept and folded, never presented as finished —
    // instead of being thrown away with the live buffer.
    const partial=(next.reasoning||'').trim();
    if(partial!==''){
      next.thoughts=[...next.thoughts,{id:`th-${next.nextSeq++}`,text:partial,elapsedMs:0,interrupted:true,anchor:lastMessageId(next.messages),seq:next.reasoningSeq??next.nextSeq}];
      next.reasoningSeq=null;
      next.reasoning='';
    }
    next.reasoningSuperseded=true;
  }
  if(event.type==='user_message_added'){next.reasoning='';next.reasoningSuperseded=false;}
  if (event.type==='user_message_added'||event.type==='assistant_message_started'||event.type==='tool_call_started') {
    // One turn clock. A steer that arrives while a turn runs keeps the clock
    // it already has; the next user line after a terminal starts a new one.
    next.turnStartedAt ??= Date.now();
  }
  if (terminalEvents.has(event.type)) {
    // Turn settlement is not evidence of how an orphaned call ended.
    if (replay) {
      for (const idx of replay.runningIndices) {
        if (next.tools[idx]?.status === 'running') next.tools[idx] = {...next.tools[idx], status: 'unknown'};
      }
      replay.runningIndices.clear();
    } else if (next.tools.some(tool => tool.status === 'running')) {
      next.tools = next.tools.map(tool => tool.status === 'running' ? {...tool, status:'unknown'} : tool);
    }
    // A terminal turn owns no live activity: leaving the last label behind
    // masks the settled status the runtime reports next (TUI finish_turn clears
    // it for the same reason).
    next.activity = '';
    next.activityElapsedMs = null;
    // The turn's committed answer, recorded on its own message: a frozen turn
    // must not look like it never answered. `turnTerminalFromEvent` already
    // projects the turn once to decide whether the answer-bearing terminals
    // committed anything, so read that one projection instead of projecting
    // the same turn a second time for its text. The status rule below is the
    // one `turnTerminalFromEvent` applies for these event types; the test
    // suite pins it against the presentation function itself.
    let status;
    let answer;
    let detail = event.failure?.summary ?? event.reason ?? event.error ?? null;
    const start = next.turnStarts?.at(-1);
    const delivery = start != null && next.deliverySeq < start ? null : next.deliveryText;
    // A live terminal can settle a turn restored halfway through its log.
    const sinceStart = rows => start > 0 ? rows.filter(row => row.seq >= start) : rows;
    const turnMsgs = replay ? next.messages.slice(replay.turnMessageStart) : sinceStart(next.messages);
    const turnTools = replay ? next.tools.slice(replay.turnToolStart) : sinceStart(next.tools);
    if (event.type === 'turn_completed' || event.type === 'turn_answered' || event.type === 'turn_completed_partially_unverified') {
      answer = committedFinalAnswer(turnMsgs, turnTools, delivery);
      status = answer === null ? 'no_final_answer'
        : event.type === 'turn_answered' ? 'answered'
        : event.type === 'turn_completed' ? 'completed' : 'completed_partially_unverified';
    } else {
      status = turnTerminalFromEvent(event.type, turnMsgs, turnTools, delivery);
      answer = turnAllowsAnswer(status) ? committedFinalAnswer(turnMsgs, turnTools, delivery) : null;
    }
    if (event.type === 'turn_interrupted') detail ??= '运行进程在本轮结束前停止。';
    if(answer!==null)for(let i=next.messages.length-1;i>=0;i-=1){const message=next.messages[i];if(message.role==='assistant'&&message.text===answer){message.final=true;break;}}
    if (status === 'completed_partially_unverified') {
      const [first, ...remaining] = event.requirements;
      const chars = Array.from(first?.trim().replace(/\s+/g, ' ') ?? '');
      const title = chars.length > 72 ? `${chars.slice(0, 72).join('')}…` : chars.join('');
      detail = title ? `${title}${remaining.length ? ` 及另外 ${remaining.length} 项` : ''}` : null;
    }
    next.lastTerminal=status;
    const terminalSeq=event.seq??((next.nextSeq??0)-0.5);
    const terminal={
      seq:terminalSeq,
      eventType:event.type,
      status,
      usage:next.pendingTurnUsage??null,
      // A private history replay owns no local wall clock: projectSnapshot
      // replaces these three fields from the runtime's turn_elapsed_ms, so the
      // local stamps are never produced or spread per historical turn.
      at:replay?null:Date.now(),
      endedHm:replay?null:new Date().toLocaleTimeString('zh-CN',{hour:'2-digit',minute:'2-digit',hour12:false}),
      elapsedMs:replay?null:Number.isFinite(next.turnStartedAt)?Math.max(0,Date.now()-next.turnStartedAt):null,
      detail,
      // The runtime's own list of requirements it could not verify. The
      // delivery view shows them; a shortened title in `detail` must never be
      // the only record of what remains unverified.
      requirements: status==='completed_partially_unverified' && Array.isArray(event.requirements)
        ? event.requirements.slice(0, 50) : [],
    };
    // Only the projection's private replay may append in place to its own
    // receipt list; public applyEvent keeps copying the caller's array.
    if(replay)(next.turnTerminals??=[]).push(terminal);
    else next.turnTerminals=[...(next.turnTerminals??[]),terminal];
    next.turnStartedAt=null;
    next.pendingTurnUsage=null;
    // A segment the runtime never completed is INTERRUPTED: kept and folded,
    // never presented as finished. Terminalization must not discard it.
    const unfinished=(next.reasoning||'').trim();
    if(unfinished!=='')next.thoughts=[...next.thoughts,{id:`th-interrupted-${next.nextSeq++}`,text:unfinished,elapsedMs:0,interrupted:true,anchor:lastMessageId(next.messages),seq:next.reasoningSeq??next.nextSeq}];
    next.reasoning='';next.reasoningSuperseded=false;next.reasoningSeq=null;
  }
  return next;
}
/**
 * Apply one runtime event to a projection state, returning a fresh state.
 *
 * The replay context used internally by `projectSnapshot` is private: this
 * export takes exactly two arguments so `events.reduce(applyEvent, state)` —
 * which passes the element index as a third argument — can never inject
 * replay state or mutate the caller's previous projection.
 */
export function applyEvent(state,event) {
  return applyEventWithReplay(state,event,null);
}
export function commandEnvelope(sessionId,command,observedVersion) {
  const versioned=SNAPSHOT_VERSIONED_COMMANDS.includes(command.type);
  if(versioned&&(!Number.isSafeInteger(observedVersion)||observedVersion<0))throw new Error('snapshot version required');
  return {command_id:crypto.randomUUID(),session_id:sessionId,expected_version:versioned?observedVersion:null,issued_at:new Date().toISOString(),command};
}
export const terminalEvents = new Set(['turn_completed','turn_completed_partially_unverified','turn_completed_with_warnings','turn_answered','turn_paused','turn_blocked','turn_failed','turn_cancelled','turn_interrupted','task_cancelled','turn_truncated','turn_incomplete']);
export function approvalDecisions(request){return request.requires_human_consent?['approve_once','deny']:['approve_once','approve_session',...(request.always_persists?['approve_always']:[]),'deny'];}
export function clarificationAnswer(question,{picks=[],text='',allowEmpty=false}={}){
  const kind=question.kind??'single';text=text.trim();
  // An answer made only of pictures is still an answer for an OPEN question;
  // the pictures are the reply. A legacy single-question projection with no
  // options is open too (the TUI renders it as a text field). Choice questions
  // still require the choice the person was asked for.
  if(kind==='text'||(!(question.options??[]).length&&question.allow_other)){if(!text&&!allowEmpty)throw new Error('请输入回答');return text;}
  if(text){if(!question.allow_other)throw new Error('此问题不允许自由输入');if(picks.length)throw new Error('请选择选项或填写其他回答');return text;}
  if(picks.some(p=>!(question.options??[]).includes(p)))throw new Error('无效选项');
  if(kind==='single'&&picks.length!==1)throw new Error('请选择一项');
  if(kind==='multi'&&(picks.length<(question.min_choices??0)||picks.length>(question.max_choices??Infinity)))throw new Error(`请选择 ${question.min_choices??0} 至 ${question.max_choices??question.options?.length??0} 项`);
  return picks.length?picks.join(', '):'(none)';
}
/**
 * A terminal resync rebuilds from durable history, which does not store a
 * cancelled segment's partial reasoning. The live segment was a real runtime
 * event; keep it (deduped by anchor+text) until the session is reopened.
 */
export function retainInterruptedThoughts(next,prior){
 const kept=(prior?.thoughts??[]).filter(thought=>thought.interrupted===true);
 if(!kept.length)return next;
 const seen=new Set((next.thoughts??[]).map(thought=>`${thought.anchor??''}\u0000${thought.text}`));
 const extra=kept.filter(thought=>!seen.has(`${thought.anchor??''}\u0000${thought.text}`));
 return extra.length?{...next,thoughts:[...(next.thoughts??[]),...extra]}:next;
}

export function applySessionMetadata(state,snapshot,{liveProjection=true}={}){
  // SessionUpdated is metadata-only by the existing client protocol. A command
  // receipt is not a transcript checkpoint; live messages remain event-derived.
  const metadata={...snapshot};delete metadata.messages;
  // An omitted optional fact is the ABSENCE of that fact, not "unchanged". A
  // goal that settled arrives without `execution_task`; spreading the old
  // session must not resurrect the owed-goal badge the Runtime just cleared.
  if(!Object.hasOwn(metadata,'execution_task'))metadata.execution_task=undefined;
  if(!Object.hasOwn(metadata,'task_terminal'))metadata.task_terminal=undefined;
  if(!Object.hasOwn(metadata,'model_switch'))metadata.model_switch=undefined;
  if(!Object.hasOwn(metadata,'execution_workspace'))metadata.execution_workspace=undefined;
  // The header/picker shows the session's NEXT model (the committed choice).
  // `model` names the model a live turn is still sending to; showing it as
  // the selection would present the old model as current after a mid-turn
  // switch. An older runtime omits `configured_model`.
  const session = {...state.session, ...metadata};
  if ('model' in metadata && !('configured_model' in metadata)) delete session.configured_model;
  const modelChanged = contextModelChanged(state.session, session);
  const next = {...state, session, status:snapshot.task_status ?? snapshot.status ?? state.status,
    ...(modelChanged ? {contextUsage:null, contextQuery:null, contextCompacted:false} : {})};
  // A fetched confirmation snapshot carries no event sequence and may be taken
  // before the turn produces its plan, so absence cannot clear a live plan or
  // diff. An explicit active plan can fill in a missing or historical one.
  if(!liveProjection)return snapshot.plan?.state==='active'&&state.plan?.state!=='active'
    ? {...next,plan:snapshot.plan} : next;
  // A running admission broadcast is captured asynchronously. It can arrive
  // after a newer PlanUpdated, with no plan or with earlier steps. Its
  // settings sequence does not order those plan facts. PlanUpdated owns live
  // changes; a settled snapshot can supply the durable lifecycle.
  const plan = ['running', 'waiting_user'].includes(next.status) && state.plan?.state === 'active'
    ? state.plan : snapshot.plan ?? null;
  return {...next,plan,diff:snapshot.diff??null,diffError:snapshot.diff?null:state.diffError};
}

export function uploadDraft(draft,update){
 if(update.remove)return draft.filter(item=>item.key!==update.remove&&item.attachment?.id!==update.remove);
 const index=draft.findIndex(item=>(update.attachment&&item.attachment?.id===update.attachment.id)||(update.key&&item.key===update.key));
 const previous=draft[index];
 if(previous?.status==='ready'&&update.status!=='ready')return draft;
 const item={...previous,...update,key:previous?.key??update.key??update.attachment?.id};
 if(['ready','uploading'].includes(update.status))delete item.error;
 return index<0?[...draft,item]:draft.map((entry,i)=>i===index?item:entry);
}

export function applyUploadEvent(draft,event){
 if(!event.command_id)return draft;
 const pending=draft.find(item=>item.import_id===event.command_id&&['queued','unknown','uploading'].includes(item.status));
 if(!pending)return draft;
 if(event.type==='attachment_added')return uploadDraft(draft,{key:pending.key,status:'ready',attachment:event.attachment});
 if(event.type==='attachment_processing_failed')return uploadDraft(draft,{key:pending.key,status:'failed',error:{message:event.error}});
 return draft;
}

export function reconcileUploadReply(draft,reply,earlyEvents){const updated=uploadDraft(draft,reply);return earlyEvents.reduce((state,event)=>applyUploadEvent(state,event),updated);}

export function workspaceDraftText({isHome,text,homeDraft}){return isHome?text:homeDraft??'';}

export function attachmentSubmissionError(attachments){return attachments.some(ref=>ref.kind!=='image')?'普通文件已上传，当前暂不能发送给模型。移除附件后可发送文字。':'';}

/**
 * Reconcile the rows a client already showed against the runtime's durable
 * background records. `active` is the live registry; a prior row the registry
 * no longer holds settles from its record and is never silently kept as
 * running. A row with no record at all cannot prove any outcome, so it becomes
 * unknown rather than either running or completed.
 *
 * A cold start has no prior rows. Durable Lost/Unknown outcomes are still
 * restored, because hiding work whose result cannot be proven is as false as
 * showing it as running; completed history is not resurrected.
 */
export function reconcileBackgroundJobs({active=[],prior=[],records=[],settled=[]}={}){
  const activeJobs=[];
  const activeIds=new Set();
  const settledJobs=[...settled];
  const settledIds=new Set(settledJobs.map(job=>job.task_id));
  const byId=new Map((records??[]).map(record=>[record.task_id,record]));
  for(const job of active??[]){
    // The durable record is the authority even while the registry still lists
    // the task: an outcome that is already lost or unknown cannot be shown as
    // this client's live work.
    const record=byId.get(job.task_id);
    if(record&&record.state!=='running'){
      settledJobs.push({...job,...settledBackgroundRow(job,record)});
      settledIds.add(job.task_id);
      continue;
    }
    activeJobs.push(job);
    activeIds.add(job.task_id);
  }
  for(const job of prior??[]){
    if(activeIds.has(job.task_id)||settledIds.has(job.task_id))continue;
    const record=byId.get(job.task_id);
    // The durable record still says the live registry holds this task: its
    // absence from the blocker list is not proof of termination.
    if(record?.state==='running'){activeJobs.push(job);activeIds.add(job.task_id);continue;}
    settledJobs.push({...job,...settledBackgroundRow(job,record)});
    settledIds.add(job.task_id);
  }
  // Restore the records no client row covered. The runtime's durable log is
  // the only evidence a newly opened window has, and an unprovable outcome
  // must remain visible as such.
  const restored=[];
  for(const record of records??[]){
    if(!['lost','unknown'].includes(record?.state))continue;
    if(activeIds.has(record.task_id)||settledIds.has(record.task_id))continue;
    const job={task_id:record.task_id,program:record.program,args:record.args,output:record.output};
    restored.push({...job,...settledBackgroundRow(job,record)});
    settledIds.add(record.task_id);
  }
  // Record order is start order, so older history precedes rows this client
  // settled after the snapshot.
  return {backgroundTasks:activeJobs,settledBackgroundTasks:[...restored,...settledJobs].slice(-20)};
}

function settledBackgroundRow(job,record){
  const state=record?.state;
  const stopped=state==='cancelled';
  const status=stopped?'completed':['completed','failed','lost','conflict'].includes(state)?state:'unknown';
  const duration=record?.duration_ms??job.duration_ms;
  return {
    program:record?.program??job.program,
    args:record?.args??job.args,
    status,
    // A measured lifetime ends at the proven loss, not when this client read
    // the snapshot; rows without one keep the client's observed span.
    finished_at:Number.isFinite(duration)&&Number.isFinite(job.started_at)?job.started_at+duration:Date.now(),
    output:record?.output||job.output||'',
    exit_code:record?.exit_code??job.exit_code,
    duration_ms:duration,
    stopped,
  };
}

/**
 * Wording and tone for a settled background row. A row whose outcome cannot be
 * proven keeps its own words and a warning tone; only a recorded failure is
 * presented as a failure.
 */
export function settledJobState(job){
  // A stopped task is not a failure however its exit code reads (the exit
  // event's own rule); check the stop fact before the ok flag.
  if(job.stopped)return {label:'已停止',dot:'warning'};
  if(job.status==='lost')return {label:'状态未知',dot:'warning'};
  if(job.status==='conflict')return {label:'标识冲突',dot:'failed'};
  if(job.status==='unknown')return {label:'结果未知',dot:'warning'};
  if(job.status==='failed')return {label:'已失败',dot:'failed'};
  return {label:'已完成',dot:'done'};
}

export function permissionCommand(sessionId,mode){if(!sessionId||!['full_access','assisted','request_approval'].includes(mode))throw new Error('无效的权限模式');return {type:'set_permission_profile',session_id:sessionId,mode};}
export function permissionConfirmed(current,sessionId,mode){return current?.session.id===sessionId&&current.session.mode===mode;}

export function workbenchLayout({viewport,sidebarWidth,width=360,docked=true,expanded=false}){
 if(expanded)return {overlay:false,width:viewport,showContext:viewport>=560};
 // Geometry follows the reference right panel: 300px floor, 400px protected
 // centre, at most 70% of the frame, and an overlay that never exceeds the
 // viewport minus the 56px rail.
 const centerMinimum=400,rightMinimum=300;
 const available=viewport-sidebarWidth-centerMinimum;
 const overlay=!docked||available<rightMinimum;
 const maximum=overlay?Math.max(1,viewport-56):Math.min(Math.max(1,available),Math.round(viewport*0.7));
 const actual=Math.min(Math.max(rightMinimum,width),Math.max(1,maximum));
 return {overlay,width:actual,showContext:actual>=560};
}

export function beginDiffQuery(state,id){return {...state,diffQuery:{id,status:'pending',error:null}};}
export function expireDiffQuery(state,id,message){if(state.diffQuery?.id!==id||state.diffQuery.status!=='pending')return state;return {...state,diffQuery:{...state.diffQuery,status:'unknown',error:message}};}

export function beginReadQuery(prior,sessionId,id,eventType){return {sessionId,id,eventType,status:'pending',data:prior?.data??null,error:null};}
export function applyReadResult(read,frame){if(!read||!['pending','unknown'].includes(read.status)||frame.session_id!==read.sessionId||frame.event!=='runtime'||frame.data?.type!==read.eventType||frame.data.query_id!==read.id)return read;return {...read,status:'confirmed',data:frame.data,error:null};}
export function expireReadQuery(read,id,message){if(read?.id!==id||read.status!=='pending')return read;return {...read,status:'unknown',error:message};}
