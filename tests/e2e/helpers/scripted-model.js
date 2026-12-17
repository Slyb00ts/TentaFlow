// =============================================================================
// File: tests/e2e/helpers/scripted-model.js
// Description: Zero-dep OpenAI-compatible endpoint that plays a FIXED script of
//              tool calls, so an agent turn is deterministic in CI. It exists to
//              exercise the Code Studio harness end to end - flow engine →
//              llm block → tool_exec → core.* tools → PEP → patch set → git -
//              without depending on a real model being reachable or on a real
//              model deciding to do the same thing twice.
//
//              What is NOT faked: everything downstream of the tool call. The
//              file is really written through the tool layer, the PEP really
//              gates it and git really commits it.
//
// Example:
//   const model = startScriptedModel({ script: helloWorldScript('hello.py') });
//   // ... point an `openai-compatible` service at model.baseUrl ...
//   model.stop();
//
//   // A long answer delivered as SSE chunks over ~15 s (see `streamSay`):
//   const slow = startScriptedModel({ scripts: [
//     { match: 'Pytanie:', repeat: true, steps: [streamSay(longAnswerChunks())] },
//   ] });
//   // slow.streams[0].chunksSent grows while the answer streams; `aborted`
//   // turns true when the client closes the response early.
// =============================================================================

const http = require('http');

// ---------------------------------------------------------------------------
// Scripts
// ---------------------------------------------------------------------------

// One turn of the agent loop. `tool` produces an assistant message carrying a
// tool call; `say` produces a plain assistant message, which is what ends the
// loop (the region stops on the first assistant turn without tool calls).
function tool(name, args) {
  return { kind: 'tool', name, args };
}
function say(text) {
  return { kind: 'say', text };
}
// A plain answer delivered piece by piece: one SSE chunk per entry of
// `chunks`, `intervalMs` apart. A real model streams tokens for seconds; what a
// client does WHILE an answer is still arriving (other clicks, leaving the
// view, a cancelled request) is exactly what a one-shot answer never tests. A
// non-streaming request gets the joined text at once.
function streamSay(chunks, { intervalMs = 50 } = {}) {
  if (!Array.isArray(chunks) || chunks.length === 0) {
    throw new Error('scripted-model: streamSay needs a non-empty chunk list');
  }
  return { kind: 'stream', chunks, intervalMs };
}

// Chunks of a long answer, `durationMs / intervalMs` of them. Every chunk is
// a short numbered phrase so a growing text is easy to measure. `citations`
// are inserted verbatim at the given chunk positions - pass a marker split in
// two (`'['` then `'7] '`) to prove a filter that works chunk by chunk.
function longAnswerChunks({ durationMs = 15_000, intervalMs = 50, citations = {} } = {}) {
  const count = Math.max(1, Math.round(durationMs / intervalMs));
  const chunks = [];
  for (let i = 0; i < count; i += 1) {
    chunks.push(`slowo${i} `);
    if (Object.hasOwn(citations, i)) {
      const extra = citations[i];
      for (const piece of Array.isArray(extra) ? extra : [extra]) chunks.push(piece);
    }
  }
  return chunks;
}

// The canonical "write a program" script: look around, write the file, run it,
// then answer. Four turns, so the loop iterates and the UI shows real rows.
function helloWorldScript({ path = 'hello.py', message = 'Witaj z Code Studio' } = {}) {
  const content = [
    '#!/usr/bin/env python3',
    '"""Napisane przez agenta Code Studio w teście e2e."""',
    '',
    '',
    'def main() -> None:',
    `    print("${message}")`,
    '',
    '',
    'if __name__ == "__main__":',
    '    main()',
    '',
  ].join('\n');

  return [
    tool('core.workspace_info', {}),
    // expected_blob_id = "" asserts the file does not exist yet, which is the
    // contract for a create (builtins.rs, CoreToolName::FsWrite).
    tool('core.fs_write', { path, content, expected_blob_id: '' }),
    tool('core.exec', { argv: ['python3', path] }),
    // Asking for a commit is what MATERIALISES the patch set: `core.git_commit`
    // without an accepted review opens the review and parks (that contract is
    // spelled out in the orchestrator's own system prompt). Writing a file does
    // not create one on its own - the agent decides when the work is reviewable.
    tool('core.git_commit', {
      message: 'feat: add hello.py\n\nWritten by the Code Studio agent in an e2e run.',
    }),
    say(
      `Napisałem \`${path}\` i uruchomiłem go - wypisuje „${message}". ` +
        'Zmiana czeka na Twój przegląd.',
    ),
  ];
}

// Pulls run ids out of the tool results already in the conversation. The spawn
// result is a `tool` message; rather than depend on its exact shape, take every
// UUID it mentions - in this scenario the only ones present are the children's.
function runIdsFromConversation(request) {
  const ids = [];
  const uuid = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi;
  for (const m of request?.messages ?? []) {
    if (m.role !== 'tool') continue;
    const text = typeof m.content === 'string' ? m.content : JSON.stringify(m.content ?? '');
    for (const hit of text.match(uuid) ?? []) if (!ids.includes(hit)) ids.push(hit);
  }
  return ids;
}

// Delegation scenario. The orchestrator hands the work to a specialist, checks
// on it, waits for it, then answers - which is the whole "does it run and
// control subagents" question. Keyed by role because the parent and the child
// are two different agents hitting the same endpoint.
function delegationScripts({ path = 'from_subagent.py', message = 'Napisane przez subagenta' } = {}) {
  const content = [
    '#!/usr/bin/env python3',
    `print("${message}")`,
    '',
  ].join('\n');

  return [
    {
      // NOT a tool name: the agent-builder prompt embeds the live tool
      // catalogue, so `core.agent_spawn` appears there too and stole this
      // route. Match on prose that only this agent's prompt contains.
      match: 'Jesteś agentem programistycznym',
      steps: [
        tool('core.workspace_info', {}),
        tool('core.agent_spawn', {
          agent_name: 'code-implementer',
          task: `Utwórz plik ${path}, który wypisuje „${message}".`,
        }),
        // Can the parent see what the child is doing?
        tool('core.agent_list', {}),
        // Can it wait for it? The ids come from the spawn result that the
        // harness fed back into the conversation as a `tool` message.
        tool('core.agent_wait', (req) => ({
          run_ids: runIdsFromConversation(req),
          timeout_secs: 120,
        })),
        say('Subagent skończył, plik jest w drzewie roboczym.'),
      ],
    },
    {
      // Marker taken from the real request (dumped in the spec): the builder's
      // system prompt opens with this sentence. Matching the JSON contract text
      // was guesswork and did not hold.
      match: 'asystentem tworzenia agentów',
      steps: [
        // Deliberately wrapped in prose AND a code fence: the handler extracts
        // the first balanced {...} block precisely because models do this.
        say(
          'Jasne, proponuję takiego agenta:\n\n```json\n' +
          JSON.stringify({
            reply: 'Proponuję agenta do przeglądu bezpieczeństwa kodu.',
            proposal: {
              name: 'security-reviewer',
              display_name: 'Recenzent bezpieczeństwa',
              description: 'Przegląda zmiany w kodzie pod kątem podatności.',
              system_prompt: 'Jesteś recenzentem bezpieczeństwa. Czytasz kod i wskazujesz podatności.',
              tools: ['core.skill_view'],
              max_iterations: 25,
            },
          }) +
          '\n```\n\nDaj znać, czy dodać mu narzędzia sieciowe.',
        ),
      ],
    },
    {
      // code-implementer's system prompt opens with this sentence.
      match: 'Piszesz kod',
      steps: [
        tool('core.fs_write', { path, content, expected_blob_id: '' }),
        say(`Utworzyłem ${path}.`),
      ],
    },
  ];
}


// Routes for the ENFORCED pipeline (harness variant C). After the orchestrator's
// turn the graph delegates to a planner, a critic, an implementer, a tester and
// a critic again - five agents hitting this same endpoint. Without a route each
// they would share one cursor and read each other's lines.
//
// The critics approve immediately, so each review loop turns once: the loop
// mechanics are proven by the gate's own unit tests, and an e2e that argued for
// ten rounds would only prove that waiting works.
function enforcedPipelineScripts() {
  return [
    {
      // The planner's system prompt opens with this sentence. It writes the plan
      // as ROWS - prose would not be checkable, and the build loop's task gate
      // reads the rows rather than the conversation.
      match: 'Jesteś planistą zmian w kodzie',
      steps: [
        tool('core.task_plan', {
          tasks: [
            { title: 'Napisać program wypisujący powitanie',
              detail: 'plik hello.py istnieje i wypisuje tekst' },
          ],
        }),
        say('Plan zapisany: jedno zadanie.'),
      ],
    },
    {
      // Both critics share one agent, so one route serves the plan review and
      // the build review. `BEZ UWAG` is the marker the seeded gate matches.
      match: 'Jesteś krytykiem',
      // Both critics are the same agent and a review loop asks every round, so
      // this answer has to be available more than once.
      repeat: true,
      steps: [say('Sprawdziłem względem pierwotnych wytycznych - BEZ UWAG.')],
    },
    {
      // The implementer works the plan and closes it. Leaving a task open is
      // what keeps the build loop turning, so this is also the step that proves
      // the gate can be satisfied at all.
      match: 'Piszesz kod',
      steps: [
        tool('core.task_list', {}),
        tool('core.task_update', { ordinal: 1, status: 'done' }),
        say('Zadanie z planu było już wykonane w turze orkiestratora - odhaczyłem je.'),
      ],
    },
    {
      match: 'Uruchamiasz testy i buildy',
      steps: [say('Uruchomiłem hello.py - wypisuje oczekiwany tekst. Nic nie jest czerwone.')],
    },
  ];
}

// ---------------------------------------------------------------------------
// Server
// ---------------------------------------------------------------------------

function chunkOf(id, model, delta, finishReason) {
  return `data: ${JSON.stringify({
    id,
    object: 'chat.completion.chunk',
    created: Math.floor(Date.now() / 1000),
    model,
    choices: [{ index: 0, delta, finish_reason: finishReason ?? null }],
  })}\n\n`;
}

function bodyFor(step, id, model, request) {
  if (step.kind === 'tool') {
    // `args` may be a function so a step can depend on what came back earlier -
    // core.agent_wait needs the run ids that core.agent_spawn just minted.
    const args = typeof step.args === 'function' ? step.args(request) : step.args;
    return {
      message: {
        role: 'assistant',
        content: null,
        tool_calls: [
          {
            id: `call_${id}`,
            type: 'function',
            function: { name: step.name, arguments: JSON.stringify(args) },
          },
        ],
      },
      finish_reason: 'tool_calls',
    };
  }
  if (step.kind === 'stream') {
    return {
      message: { role: 'assistant', content: step.chunks.join('') },
      finish_reason: 'stop',
    };
  }
  return {
    message: { role: 'assistant', content: step.text },
    finish_reason: 'stop',
  };
}

/**
 * Starts the scripted endpoint.
 *
 * @param {object}   opts
 * @param {Array}    opts.script      steps produced by `tool()` / `say()`
 * @param {string}   opts.modelId     id advertised on /v1/models
 * @param {number}   opts.port        0 = ephemeral (read `.port` after start)
 * @param {number}   opts.delayMs     how long every answer "thinks" before it is
 *                                    sent; a step's own `delayMs` wins. A real
 *                                    model spends seconds to minutes per step,
 *                                    and what the UI shows DURING that wait is
 *                                    exactly what an instant script never tests.
 * @returns {{port:number, baseUrl:string, calls:Array, stop:Function}}
 */
function startScriptedModel({
  script, scripts, modelId = 'harness-test', port = 0, delayMs = 0,
} = {}) {
  // Either one flat script, or several keyed by a marker in the system prompt so
  // a parent agent and its child can be driven independently.
  const routed = scripts ?? (script ? [{ match: null, steps: script }] : null);
  if (!Array.isArray(routed) || routed.length === 0) {
    throw new Error('scripted-model: pass `script` or `scripts`');
  }
  const cursors = new Map(routed.map((r, i) => [i, 0]));

  // Every prompt the harness sent, so a spec can assert what the agent saw
  // (system prompt, tool catalogue, tool results fed back into the loop).
  const calls = [];
  // One record per chunked answer (`streamSay`): how far it got and whether
  // the client walked away before the end. Lets a spec prove that cancelling
  // on the client really closed the upstream request.
  const streams = [];
  let cursor = 0;

  const server = http.createServer((req, res) => {
    const url = req.url.split('?')[0];

    // Health / discovery - the external provider probes this.
    if (req.method === 'GET' && (url === '/v1/models' || url === '/models')) {
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ object: 'list', data: [{ id: modelId, object: 'model' }] }));
      return;
    }

    if (req.method === 'POST' && (url === '/v1/chat/completions' || url === '/chat/completions')) {
      let raw = '';
      req.on('data', (c) => { raw += c; });
      req.on('end', () => {
        let parsed = {};
        try { parsed = JSON.parse(raw || '{}'); } catch { /* keep {} */ }
        calls.push(parsed);

        // Route on the prompt. Prefer the system role, but fall back to the whole
        // conversation: not every caller puts its instructions in a system
        // message (the agent builder passes its contract differently).
        const textOf = (m) => (typeof m.content === 'string' ? m.content : JSON.stringify(m.content ?? ''));
        const systemText = (parsed.messages ?? []).filter((m) => m.role === 'system').map(textOf).join('\n');
        const allText = (parsed.messages ?? []).map(textOf).join('\n');
        let idx = routed.findIndex((r) => r.match && systemText.includes(r.match));
        if (idx < 0) idx = routed.findIndex((r) => r.match && allText.includes(r.match));
        if (idx < 0) idx = routed.findIndex((r) => !r.match);
        if (idx < 0) idx = 0;

        const route = routed[idx];
        const steps = route.steps;
        const at = cursors.get(idx) ?? 0;
        if (process.env.SCRIPTED_MODEL_DEBUG) {
          console.log(`[scripted] route idx=${idx} match=${JSON.stringify(routed[idx].match)} `
            + `cursor=${at}/${steps.length} systemLen=${systemText.length}`);
        }
        // Past the end the model just stops, so a harness bug that loops forever
        // fails as a timeout instead of hanging the CI box.
        // A `repeat` route keeps answering with its last line: two critics share
        // one agent, and a review loop asks the same role every round.
        const step = at < steps.length
          ? steps[at]
          : (route.repeat ? steps[steps.length - 1] : say('Skrypt testowy się skończył.'));
        // A `cycle` route wraps instead of stopping, so a SECOND turn on the same
        // node replays the same script. Without it a route is exhausted by the
        // first turn and every later one gets the "script over" line - which for
        // an agent whose prompt makes it act only on a tool call means the turn
        // does nothing at all. The cursor is what wraps, not the fallback above,
        // so `at` stays inside the script and the two options do not interact.
        cursors.set(idx, route.cycle ? (at + 1) % steps.length : at + 1);
        cursor += 1;

        const id = `cmpl-${cursor}`;
        const { message, finish_reason: finish } = bodyFor(step, cursor, modelId, parsed);
        if (step.kind === 'stream' && parsed.stream) {
          setTimeout(() => respondChunked(res, id, step, idx), step.delayMs ?? delayMs);
          return;
        }
        setTimeout(() => respond(res, id, message, finish, parsed), step.delayMs ?? delayMs);
      });
      return;
    }

    res.writeHead(404, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ error: { message: `no route for ${req.method} ${url}` } }));
  });

  function respond(res, id, message, finish, parsed) {
    if (parsed.stream) {
      res.writeHead(200, {
        'content-type': 'text/event-stream',
        'cache-control': 'no-cache',
        connection: 'keep-alive',
      });
      if (message.tool_calls) {
        res.write(chunkOf(id, modelId, { role: 'assistant', tool_calls: message.tool_calls }));
      } else {
        res.write(chunkOf(id, modelId, { role: 'assistant', content: message.content }));
      }
      res.write(chunkOf(id, modelId, {}, finish));
      res.write('data: [DONE]\n\n');
      res.end();
      return;
    }

    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify({
      id,
      object: 'chat.completion',
      created: Math.floor(Date.now() / 1000),
      model: modelId,
      choices: [{ index: 0, message, finish_reason: finish }],
      usage: { prompt_tokens: 512, completion_tokens: 64, total_tokens: 576 },
    }));
  }

  // Writes `step.chunks` as SSE, one per interval, and stops writing the moment
  // the client closes the response - a cancelled stream must not keep a timer
  // writing into a dead socket, and the record says when that happened.
  function respondChunked(res, id, step, routeIdx) {
    const record = {
      id,
      route: routeIdx,
      total: step.chunks.length,
      chunksSent: 0,
      startedAt: Date.now(),
      finishedAt: null,
      aborted: false,
      abortedAt: null,
    };
    streams.push(record);
    res.writeHead(200, {
      'content-type': 'text/event-stream',
      'cache-control': 'no-cache',
      connection: 'keep-alive',
    });
    let timer = null;
    res.on('close', () => {
      if (record.finishedAt != null) return;
      record.aborted = true;
      record.abortedAt = Date.now();
      clearTimeout(timer);
    });
    const next = () => {
      if (record.aborted) return;
      if (record.chunksSent < step.chunks.length) {
        const delta = record.chunksSent === 0
          ? { role: 'assistant', content: step.chunks[0] }
          : { content: step.chunks[record.chunksSent] };
        res.write(chunkOf(id, modelId, delta));
        record.chunksSent += 1;
        timer = setTimeout(next, step.intervalMs);
        return;
      }
      record.finishedAt = Date.now();
      res.write(chunkOf(id, modelId, {}, 'stop'));
      res.write('data: [DONE]\n\n');
      res.end();
    };
    next();
  }

  server.listen(port, '127.0.0.1');

  return {
    get port() { return server.address()?.port; },
    get baseUrl() { return `http://127.0.0.1:${server.address()?.port}/v1`; },
    get calls() { return calls; },
    get streams() { return streams; },
    get consumed() { return cursor; },
    stop() { try { server.close(); } catch { /* already down */ } },
  };
}

module.exports = {
  startScriptedModel, helloWorldScript, delegationScripts, enforcedPipelineScripts, tool, say,
  streamSay, longAnswerChunks,
};
