import {SNAPSHOT_VERSIONED_COMMANDS} from './command-policy.gen.mjs';
import {
  applyReviewEvent,
  reconcileReviewHistory,
} from './review.mjs';
import {skillDeliveryNotice} from './skills-settings.mjs';
import {applyUserShellEvent} from './user-shell.mjs';
// Presentation only: snapshots and events come from the Rust client protocol.
//
// Execution semantics live in `presentation.mjs` (Contract v1); this module
// only carries the runtime facts the renderer and the conformance test project.
import {
  committedFinalAnswer,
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

export function projectSnapshot(snapshot, history = embeddedHistory(snapshot) ?? [], { awaitingHistory = false } = {}) {
  let state = {session:snapshot, messages:[], reviews:[], nextSeq:0, status:snapshot.task_status ?? snapshot.status ?? 'unknown', tools:[], thoughts:[], reasoning:'', reasoningSuperseded:false, approvals:[], clarifications:[], definitionTrust:[], btw:null, activity:'', activityElapsedMs:null, plan:snapshot.plan??null,diff:snapshot.diff??null,diffError:null,streamingMessageId:null,lastTerminal:null,turnErrors:[],turnTerminals:[],turnStartedAt:null,budget:null,deliveryText:null,deliverySeq:null,historyPending:false};
  if (history.length > 0) {
    // The durable log is the conversation; the snapshot's `messages` are the
    // ACTIVE MODEL CONTEXT (`/compact` leaves one summary row there). Replaying
    // the runtime's own normalized events through the SAME mapping the live
    // stream uses is what keeps a reopened session's chronology whole.
    let anchor=null;
    for (const [index, entry] of history.entries()) {
      const raw=entry.event ?? entry;
      if(raw.type==='user_message_added')anchor=raw.message.id;
      if(raw.type==='assistant_message_started')anchor=raw.message_id;
      const event={...raw,seq:index,historyReplay:true};
      if(raw.type==='reasoning_started'||raw.type==='reasoning_delta'||raw.type==='reasoning_completed')state=applyEvent(state,event);
      else state=applyEvent(state,{...event,anchor});
      // The durable record supplies wall time; replay itself has no clock.
      if (['user_message_added','assistant_message_started','assistant_message_completed'].includes(raw.type)) {
        const id = raw.type === 'user_message_added' ? raw.message.id : raw.message_id;
        const message = state.messages.find(item => item.id === id);
        const time = messageTime({time:entry.at});
        if (message && time) message.time = time;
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
  for (const tool of snapshot.active_tools ?? []) state = applyEvent(state,{type:'tool_call_started',...tool,id:tool.id ?? tool.call_id,name:tool.name,arguments:tool.arguments,snapshotContext:true});
  // The durable history's turn terminal is the runtime's own fact: without it a
  // reopened turn could not tell an answer from interim narration (Contract §I9).
  const terminalEntry = [...history].reverse().find(entry=>terminalEvents.has((entry.event??entry).type));
  const terminal = terminalEntry?.event?.type;
  if (terminal) state = {...state, lastTerminal: turnTerminalFromEvent(terminal, state.messages, state.tools)};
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
  return state;
}
/** The message a process row belongs to: the newest one when the row began. */
function lastMessageId(messages){return messages&&messages.length?messages[messages.length-1].id:null;}

function applyToolEvent(state, event) {
  const tools = state.tools.map(t=>({...t}));
  let nextSeq = state.nextSeq ?? 0;
  let tool = tools.find(t=>t.id===event.id);
  if (event.type === 'tool_call_started') {
    if (!tool) {
      // A batch is OBSERVED here, never inferred later: this call starts while
      // those parallel calls are still running, so they were in flight
      // together (Contract v1 §I3).
      let batch = null;
      if (event.parallel) {
        const inFlight = tools.filter(t=>t.status==='running'&&t.parallel);
        if (inFlight.length > 0) {
          batch = inFlight.find(t=>t.batch!=null)?.batch ?? Math.max(-1,...tools.map(t=>t.batch??-1)) + 1;
          for (const t of inFlight) t.batch = batch;
        }
      }
      tools.push({id:event.id,name:event.name,arguments:event.arguments,status:'running',preview:event.output_tail??'',anchor:'anchor' in event?event.anchor:state.messages?.at(-1)?.id,parallel:!!event.parallel,modelStep:event.model_step??null,
        // The runtime's answer classification. `?? 'work'` is the conservative
        // read of a peer that did not state it (AnswerEffect::unstated), never
        // a local decision about the tool name.
        answerEffect:event.answer_effect??'work',appliedDiff:null,batch,seq:event.seq??nextSeq++,
        ...(event.snapshotContext?{snapshotContext:true}:{live:true})});
    }
  } else if (event.type === 'tool_task_outcome') {
    // The structured task outcome is separate from the tool operation's ok
    // flag. It arrives before the completion; keep both facts distinct.
    if (!tool) {tool={id:event.id,name:'工具',arguments:'',status:'unknown',preview:'',appliedDiff:null,parallel:false,modelStep:null,answerEffect:'work',batch:null,live:true}; tools.push(tool);}
    tool.taskOutcome = event.outcome;
    return {...state,tools,nextSeq};
  } else if (event.type === 'tool_call_images') {
    // The runtime archived the bytes a tool returned; the event carries
    // content hashes, never the picture. A call that reported images but
    // could not store them keeps the reason so the card can say so.
    if (!tool) {tool={id:event.id,name:'工具',arguments:'',status:'unknown',preview:'',appliedDiff:null,parallel:false,modelStep:null,answerEffect:'work',batch:null,live:true}; tools.push(tool);}
    tool.images = Array.isArray(event.images) ? event.images.map(image=>({...image})) : [];
    tool.imagesError = event.error ?? null;
    return {...state,tools,nextSeq};
  } else if (event.type === 'tool_call_completed' || event.type === 'tool_call_output') {
    if (!tool) {tool={id:event.id,name:'工具',arguments:'',status:'unknown',preview:'',appliedDiff:null,parallel:false,modelStep:null,answerEffect:'work',batch:null,live:true}; tools.push(tool);}
    delete tool.snapshotContext;
    tool.live = true;
    if (event.type === 'tool_call_completed') Object.assign(tool,{status:toolStatusFromOutcome(event.ok,event.stop,tool.taskOutcome),preview:event.preview,exit_code:event.exit_code,appliedDiff:event.applied_diff??null});
    // A finished call no longer owns the live label (TUI clears activity on
    // the same event); the next progress event or the turn's clock takes over.
    if (event.type === 'tool_call_completed') return {...state,tools,nextSeq,activity:'',activityElapsedMs:null};
    else tool.preview = (tool.preview + event.chunk).slice(-16000);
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
  const floor = Math.max(seqMax(restored.messages), seqMax(restored.tools));
  let nextSeq = Math.max(restored.nextSeq ?? 0, live.nextSeq ?? 0, floor);
  const adopt = entry => {
    const seq = typeof entry.seq === 'number' && entry.seq >= floor ? entry.seq : nextSeq++;
    nextSeq = Math.max(nextSeq, seq + 1);
    return { ...entry, seq };
  };
  const liveMessages = live.messages ?? [];
  const liveMessageById = new Map(liveMessages.map(message => [message.id, message]));
  const matched = new Set();
  for (const message of restored.messages) if (liveMessageById.has(message.id)) matched.add(message.id);
  // Durable history re-creates user message ids on replay, so an id-only match
  // would append every user line a second time. Match unmatched restored rows
  // against the next unmatched live row with the same role and text, in order.
  let cursor = 0;
  for (const message of restored.messages) {
    if (liveMessageById.has(message.id)) continue;
    // Event-backed notices can be live-only. Keep the notice itself, but
    // don't let it block matching the next durable assistant reply.
    while (cursor < liveMessages.length) {
      const row = liveMessages[cursor];
      if (!matched.has(row.id) && !row.snapshotContext
        && !(row.kind === 'runtime_notice' && message.kind !== 'runtime_notice')) break;
      cursor += 1;
    }
    const candidate = liveMessages[cursor];
    if (!candidate) break;
    const sameKind = candidate.role === message.role && (candidate.kind ?? null) === (message.kind ?? null);
    // A durable partial carries the runtime's interruption note that the live
    // row never saw, while a live stream can hold a prefix of the durable text.
    // Assistant identity is therefore prefix-equivalence in either direction;
    // empty placeholders never match.
    const liveText = String(candidate.text ?? '');
    const restoredText = String(message.text ?? '');
    const sameText = liveText === restoredText
      || (message.role === 'assistant' && liveText !== '' && restoredText !== ''
        && (liveText.startsWith(restoredText) || restoredText.startsWith(liveText)
          || restoredText.endsWith(liveText)));
    if (sameKind && sameText) { matched.add(candidate.id); cursor += 1; }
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
  const terminalRank = status => status === 'running' ? 0 : 1;
  const restoredTools = new Set(restored.tools.map(tool => tool.id));
  const liveTools = new Map(live.tools.map(tool => [tool.id, tool]));
  const tools = restored.tools.map(tool => {
    const current = liveTools.get(tool.id);
    if (!current) return tool;
    return terminalRank(current.status) > terminalRank(tool.status) ? { ...tool, ...current, seq: tool.seq } : tool;
  });
  const keepSnapshotTools = restored.tools.length === 0;
  for (const tool of live.tools
    .filter(item => !restoredTools.has(item.id) && (keepSnapshotTools || !item.snapshotContext))
    .sort((a, b) => (a.seq ?? 0) - (b.seq ?? 0))) {
    tools.push(adopt(tool));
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
  for (const terminal of (live.turnTerminals ?? []).slice(turnTerminals.length)) {
    turnTerminals.push(adopt(terminal));
  }
  const errorIds = new Set(restored.turnErrors.map(error => error.id));
  const errorKeys = new Set(restored.turnErrors.map(error => `${error.turn ?? ''}\u0000${error.text ?? ''}`));
  const errorKey = error => `${error.turn ?? ''}\u0000${error.text ?? ''}`;
  const turnErrors = [...restored.turnErrors];
  for (const error of live.turnErrors ?? []) {
    // The replay assigns its own seq-derived id to the same durable failure.
    // The turn ordinal plus the message text is the stable identity; merging
    // by id alone rendered the error twice after the terminal reload.
    if (errorIds.has(error.id) || errorKeys.has(errorKey(error))) continue;
    turnErrors.push(adopt(error));
  }
  return {
    ...live,
    // Authoritative history ends (or starts) the pending window; a replay that
    // answered the query always owns this flag over the prior state.
    historyPending: restored.historyPending ?? false,
    deliveryText: live.deliveryText ?? restored.deliveryText ?? null,
    deliverySeq: live.deliverySeq ?? restored.deliverySeq ?? null,
    messages,
    tools,
    thoughts,
    reviews,
    turnTerminals,
    turnErrors,
    nextSeq,
    lastTerminal: turnTerminals.length > restored.turnTerminals.length
      ? live.lastTerminal ?? restored.lastTerminal
      : restored.lastTerminal ?? live.lastTerminal,
  };
}
export function applyEvent(state,event) {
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
  let next=applyToolEvent(state,event);
  if(event.type==='turn_usage') next.pendingTurnUsage=event.usage;
  next.messages=state.messages.map(m=>({...m}));
  // Arrival order is the fact the Execution Presentation Contract groups by, so
  // every message and tool carries the same monotonic stamp.
  if (event.type==='user_message_added' && !next.messages.some(m=>m.id===event.message.id)) next.messages.push({...event.message,seq:event.seq??next.nextSeq++,live:true});
  else if (event.type==='user_message_added') {const existing=next.messages.find(m=>m.id===event.message.id);delete existing.snapshotContext;existing.live=true;}
  if (event.type==='assistant_message_started' && !next.messages.some(m=>m.id===event.message_id)) next.messages.push({id:event.message_id,role:'assistant',text:'',seq:event.seq??next.nextSeq++,live:true});
  else if (event.type==='assistant_message_started') {const existing=next.messages.find(m=>m.id===event.message_id);delete existing.snapshotContext;existing.live=true;}
  if (event.type==='assistant_text_delta') {
    let message=next.messages.find(m=>m.id===event.message_id);
    if (!message) {message={id:event.message_id,role:'assistant',text:'',seq:event.seq??next.nextSeq++,live:true};next.messages.push(message);}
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
    const text=event.failure ? event.failure.summary??null : event.error??null;
    const detail=event.failure?.detail??null;
    const anchor=event.anchor??[...next.messages].reverse().find(message=>message.role==='user')?.id??null;
    const seq=event.seq??next.nextSeq++;
    // A stable turn identity: the count of user messages consumed so far is
    // the same live and in a replay, so the merge below can recognise the
    // same error even though the synthetic seq/id differ.
    const turn=next.messages.filter(message=>message.role==='user').length;
    next.turnErrors=[...(state.turnErrors??[]),{id:`turn-error-${seq}`,text,detail,anchor,turn,seq,live:!event.historyReplay}];
  }
  if(event.type==='context_compacted'){
    // The semantic transcript keeps this runtime-authored context fact. The
    // Conversation omits the process note; Trajectory projects the event.
    next.messages=next.messages.some(m=>m.id===`compact-${event.from}-${event.to}`)?next.messages:[...next.messages,{id:`compact-${event.from}-${event.to}`,role:'user',kind:'runtime_notice',noticeKind:'compaction',text:`上下文已压缩 ${event.from} → ${event.to} 条`,seq:event.seq??next.nextSeq++}];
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
      if(!next.messages.some(m=>m.id===id)) next.messages=[...next.messages,{id,role:'user',kind:'runtime_notice',noticeKind:'skill_delivery',text,seq}];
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
    if(!next.messages.some(message=>message.id===id))next.messages=[...next.messages,{id,role:'user',kind:'runtime_notice',noticeKind:'goal_recap',recap,text:recap.display_summary||'目标回顾',seq:event.seq??next.nextSeq++}];
  }
  if(event.type==='diff_updated'){next.diff=event.diff;next.diffError=null;if(event.query_id)next.diffQuery={id:event.query_id,status:'confirmed',error:null};}
  if(event.type==='diff_failed'){next.diff=null;next.diffError=event.message;if(event.query_id)next.diffQuery={id:event.query_id,status:'failed',error:event.message};}
  if(event.type==='assistant_attempt_reset') next.messages=next.messages.filter(m=>m.id!==event.message_id);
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
  if (event.type==='agent_activity' || event.type==='command_progress') {
    next.activity=event.label;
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
    // A terminal turn owns no live activity: leaving the last label behind
    // masks the settled status the runtime reports next (TUI finish_turn clears
    // it for the same reason).
    next.activity = '';
    next.activityElapsedMs = null;
    // The turn's committed answer, recorded on its own message: a frozen turn
    // must not look like it never answered.
    const status=turnTerminalFromEvent(event.type,next.messages,next.tools,next.deliveryText);
    const answer=turnAllowsAnswer(status)?committedFinalAnswer(next.messages,next.tools,next.deliveryText):null;
    if(answer!==null)for(let i=next.messages.length-1;i>=0;i-=1){const message=next.messages[i];if(message.role==='assistant'&&message.text===answer){message.final=true;break;}}
    let detail = event.failure?.summary ?? event.reason ?? event.error ?? null;
    if (status === 'completed_partially_unverified') {
      const [first, ...remaining] = event.requirements;
      const chars = Array.from(first?.trim().replace(/\s+/g, ' ') ?? '');
      const title = chars.length > 72 ? `${chars.slice(0, 72).join('')}…` : chars.join('');
      detail = title ? `${title}${remaining.length ? ` 及另外 ${remaining.length} 项` : ''}` : null;
    }
    next.lastTerminal=status;
    const terminalSeq=event.seq??((next.nextSeq??0)-0.5);
    next.turnTerminals=[...(next.turnTerminals??[]),{
      seq:terminalSeq,
      status,
      usage:next.pendingTurnUsage??null,
      at:Date.now(),
      endedHm:new Date().toLocaleTimeString('zh-CN',{hour:'2-digit',minute:'2-digit',hour12:false}),
      elapsedMs:Number.isFinite(next.turnStartedAt)?Math.max(0,Date.now()-next.turnStartedAt):null,
      detail,
      // The runtime's own list of requirements it could not verify. The
      // delivery view shows them; a shortened title in `detail` must never be
      // the only record of what remains unverified.
      requirements: status==='completed_partially_unverified' && Array.isArray(event.requirements)
        ? event.requirements.slice(0, 50) : [],
    }];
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
  const nextModel=metadata.configured_model ?? metadata.model;
  const modelChanged=nextModel!=null&&((state.session?.model?.provider??null)!==(nextModel.provider??null)||(state.session?.model?.model??null)!==(nextModel.model??null));
  const next={...state,session:{...state.session,...metadata},status:snapshot.task_status??snapshot.status??state.status,...(modelChanged?{contextUsage:null}:{})};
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
