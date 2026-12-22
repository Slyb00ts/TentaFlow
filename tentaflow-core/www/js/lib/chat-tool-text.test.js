// ===== File: lib/chat-tool-text.test.js - only whole leading lines of written tool calls are set apart =====

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { splitToolText } from '/js/lib/chat-tool-text.js';

const CALL = '<tool_call> {"agent_name": "general", "task": {"description": "Find </b>", "sources": ["a.txt"]}}</tool_call>';

test('whole leading lines of calls are set apart, and no text is lost or taken from the answer', () => {
  const split = {
    [`${CALL}\n${CALL}\n\nThe office opens at 8.`]: [2, '\nThe office opens at 8.'],
    [`\r\n${CALL}\r\nThe answer.`]: [1, 'The answer.'],
    [`<tool_call>\n{"name": "search"}\n</tool_call>\n${CALL} ${CALL}\nThe answer.`]: [3, 'The answer.'],
    [CALL]: [1, ''],
    [`${CALL}\nThe format is:\n${CALL}`]: [1, `The format is:\n${CALL}`],
    [`${CALL}\n<tool_call> {"name": "cut`]: [1, '<tool_call> {"name": "cut'],
  };
  for (const [text, [calls, rest]] of Object.entries(split)) {
    const got = splitToolText(text);
    assert.deepEqual([got.calls, got.rest, got.notation + got.rest], [calls, rest, text]);
  }
  const answers = [
    '', 'The answer.', `The model writes:\n${CALL}`, `\`\`\`\n${CALL}\n\`\`\``, `\`${CALL}\``, `> ${CALL}`, `- ${CALL}`, `    ${CALL}`, `\t${CALL}`,
    `${CALL} is how a call looks.`, '<tool_call> opens a call.', '<tool_call>{"name": }</tool_call>\nx', '<tool_call>[]</tool_call>', '<tool_call>{}</tool_call>',
    '<tool_call>null</tool_call>', '<tool_call>{"name": "search"}', '<TOOL_CALL>{"name": "search"}</TOOL_CALL>',
  ];
  for (const text of answers) assert.deepEqual(splitToolText(text), { calls: 0, notation: '', rest: text });

  // A line still being written may go on as a sentence.
  assert.equal(splitToolText(CALL, { streaming: true }).calls, 0);
  assert.equal(splitToolText(`${CALL}\nThe`, { streaming: true }).calls, 1);
});
