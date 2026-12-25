// =============================================================================
// File: lib/agent-activity-bridge.js - the words a <tf-agent-activity> widget
//   shows, and the one line that says what an AgentRunEvent is (Harness plan
//   §3.9 / §3.11 C).
// =============================================================================

import { I18n } from '/js/i18n.js';
import { describeTool } from '/js/lib/tool-names.js';

// Maps i18n keys → the flat label dict the (i18n-agnostic) component consumes.
export function activityLabels() {
  const t = (k) => I18n.t(k);
  return {
    iteration: t('agent_activity.iteration'),
    idle: t('agent_activity.idle'),
    thinking: t('agent_activity.thinking'),
    runs_title: t('agent_activity.runs_title'),
    no_runs: t('agent_activity.no_runs'),
    timeline_title: t('agent_activity.timeline_title'),
    no_steps: t('agent_activity.no_steps'),
    cancel: t('agent_activity.cancel'),
    elapsed: t('agent_activity.elapsed'),
    tokens: t('agent_activity.tokens'),
    asks: t('agent_activity.asks'),
    assistant: t('agent_activity.assistant'),
    ask_head: t('agent_activity.ask_head'),
    question_placeholder_choices: t('agent_activity.question_placeholder_choices'),
    answer: t('agent_activity.answer'),
    question_send: t('agent_activity.question_send'),
    question_placeholder: t('agent_activity.question_placeholder'),
    perm_wants: t('agent_activity.perm_wants'),
    perm_of: t('agent_activity.perm_of'),
    perm_deny: t('agent_activity.perm_deny'),
    perm_allow_once: t('agent_activity.perm_allow_once'),
    perm_allow_run: t('agent_activity.perm_allow_run'),
    perm_always: t('agent_activity.perm_always'),
    back: t('agent_activity.back'),
    step_node: t('agent_activity.step_node'),
    step_iteration: t('agent_activity.step_iteration'),
    step_tool: t('agent_activity.step_tool'),
    tool: describeTool,
    step_compaction: t('agent_activity.step_compaction'),
    step_without_tools: t('agent_activity.step_without_tools'),
    step_router: t('agent_activity.step_router'),
    step_child: t('agent_activity.step_child'),
    // The word a multi-child spawn is stated with. `{count}` is kept as a
    // placeholder here and filled by `activityStatusText` - `I18n.t` is asked
    // WITHOUT vars, so its `interpolate` returns the template untouched.
    step_child_many: t('agent_activity.status_spawn_many'),
    step_question: t('agent_activity.step_question'),
    step_permission: t('agent_activity.step_permission'),
    step_resolved: t('agent_activity.step_resolved'),
    // The widget holds no vocabulary of its own, so the run-status words travel
    // in the same dict. TEN states from TWO translated sources, because the
    // widget is pointed at two run families: a session run (`session_runs`,
    // whose states `code-studio-session.js` already words) and an agent run
    // (`agent_runs`, whose CHECK set is the one that carries `interrupted`, and
    // which `agents.js` words through `agents.run_status_*`). Neither set
    // subsumes the other, and no state may reach the screen as a wire id on a
    // screen whose locale can already name it.
    run_status: {
      queued: t('code_studio.run_status.queued'),
      running: t('code_studio.run_status.running'),
      waiting: t('code_studio.run_status.waiting'),
      waiting_user: t('code_studio.run_status.waiting_user'),
      completed: t('code_studio.run_status.completed'),
      failed: t('code_studio.run_status.failed'),
      cancelled: t('code_studio.run_status.cancelled'),
      cancelling: t('code_studio.run_status.cancelling'),
      timed_out: t('code_studio.run_status.timed_out'),
      interrupted: t('agents.run_status_interrupted'),
    },
  };
}

// Wire a widget to a session scope. Returns a teardown function that unsubscribes
// the stream and detaches listeners. Re-call on session change.
/// One-line "what is the model doing right now", built from the raw
/// AgentRunEvent stream. Shared so the chat and the agent playground say the
/// same thing about the same event instead of each inventing its own wording.
///
/// Spawns are counted rather than listed: an agent that delegates five tasks in
/// one iteration should read as "Odpalam 5 agentów", not five separate lines
/// racing each other.
export function activityStatusText(event, labels = activityLabels()) {
  if (!event || !event.kind) return '';
  const l = labels;
  switch (event.kind) {
    case 'iteration_started':
      return event.max
        ? `${l.step_iteration} ${event.n}/${event.max}`
        : `${l.step_iteration} ${event.n}`;
    case 'tool_call_started':
      return `${l.step_tool} · ${l.tool(event.name).name}`.trim();
    case 'child_spawned': {
      const count = Number(event.count ?? 0);
      if (count > 1) {
        // The wording travels in the dict like every other word here; only the
        // number is supplied in this function. A dict without the word still
        // states the count, in the shape the single-child line already uses -
        // the number is never the part that goes missing.
        const word = l.step_child_many;
        if (typeof word === 'string' && word) {
          return word.replaceAll('{count}', String(count));
        }
        const child = typeof l.step_child === 'string' && l.step_child
          ? l.step_child
          : 'sub-agent';
        return `${child} · ${count}`;
      }
      return `${l.step_child} · ${event.agent ?? ''}`.trim();
    }
    case 'user_question':
      return l.step_question;
    case 'permission_request':
      return l.step_permission;
    case 'compaction':
      return l.step_compaction;
    default:
      return '';
  }
}
