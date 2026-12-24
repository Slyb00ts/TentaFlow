const ago = (minutes) => Date.now() - minutes * 60000;
const answer = 'W grudniu zrobiono <strong>1 284 badania TK</strong>, o 6% więcej niż w listopadzie. Najwięcej było w środy.';
const question = (kind, extra) => ({ kind, runId: 'r1', scope: 'r1', agent: 'Asystent danych', ts: Date.now(), ...extra });

export default {
  id: 'rozmowa', title: 'Rozmowa i agenci',
  boxes: [
    { title: 'Wiadomości', width: 7, tags: 'tf-chat-bubble', html: `<tf-chat-bubble role="user" sender="Anna Kowalska" time="14:32">Ile badań TK zrobiliśmy w grudniu?</tf-chat-bubble><tf-chat-bubble role="assistant" sender="Asystent" time="14:32">${answer}</tf-chat-bubble><tf-chat-bubble role="user" sender="Anna Kowalska" time="14:33">A która pracownia najwięcej?</tf-chat-bubble><tf-chat-bubble role="assistant" sender="Asystent" time="14:33" streaming status="Zapytanie do tabeli badania">Najwięcej zrobiła pracownia TK 2</tf-chat-bubble>` },
    { title: 'Twarz', width: 5, tags: 'tf-face', html: `<div class="mu-faces">${[["listen", "słucha"], ["speak", "mówi"]].map(([m, n]) => `<figure><tf-face size="${innerWidth < 640 ? 132 : 170}" mode="${m}"></tf-face><figcaption>${n}</figcaption></figure>`).join("")}</div><div class="mu-row mu-minis">${[["idle", "czeka"], ["listen", "słucha"], ["think", "myśli"], ["speak", "mówi"]].map(([m, n]) => `<span class="mu-row" style="margin:0"><tf-face size="28" mode="${m}"></tf-face>${n}</span>`).join("")}</div>` },
    { title: 'Pisanie', width: 7, tags: 'tf-chat-composer', html: `<tf-chat-composer placeholder="Napisz wiadomość…"></tf-chat-composer>` },
    { title: 'Pisanie w jednym wierszu', width: 5, tags: 'tf-chat-composer[compact]', html: `<tf-chat-composer compact placeholder="Napisz próbne pytanie"></tf-chat-composer><p class="mu-note" style="margin-top:12px">Do krótkich prób, na przykład przy ustawianiu agenta.</p>` },
    { title: 'Panel rozmowy z boku', width: 4, tags: 'tf-chat-panel', html: `<tf-chat-panel title="Asystent danych" open id="cp"></tf-chat-panel>`, mount(b) { b.querySelector('#cp').messages = [{ role: 'assistant', text: 'W czym pomóc?', sender: 'Asystent', time: '14:30' }, { role: 'user', text: 'Pokaż tabele z dawkami', sender: 'Ty', time: '14:31' }, { role: 'assistant', text: 'Są dwie: <b>dawki</b> i <b>badania</b>.', sender: 'Asystent', time: '14:31' }]; } },
    { title: 'Praca agenta', width: 8, tags: 'tf-agent-activity', html: `<div class="mu-col"><tf-agent-activity id="a1"></tf-agent-activity><tf-agent-activity id="a2" level="tree"></tf-agent-activity><tf-agent-activity id="a3"></tf-agent-activity></div>`,
      async mount(b) {
        const { activityLabels } = await import('/js/lib/agent-activity-bridge.js');
        await import('/js/components/tf-agent-activity.js');
        const [bar, tree, ask] = ['#a1', '#a2', '#a3'].map((id) => b.querySelector(id));
        for (const el of [bar, tree, ask]) el.labels = activityLabels();
        const run = (el, id, info) => el.setRunInfo(id, { startedAt: ago(2), ...info });
        run(bar, 'r1', { agent: 'Asystent danych', status: 'running' });
        run(tree, 'r1', { agent: 'Asystent danych', status: 'running', promptTokens: 1840, completionTokens: 212 });
        run(tree, 'r2', { agent: 'Szukanie w dokumentach', status: 'completed', parentRunId: 'r1', finishedAt: ago(1), promptTokens: 920, completionTokens: 88 });
        run(tree, 'r3', { agent: 'Liczenie dawek', status: 'running', parentRunId: 'r1', promptTokens: 410, completionTokens: 30 });
        run(ask, 'r1', { agent: 'Asystent danych', status: 'running' });
        ask.applyEvent(question('user_question', { question: 'Który okres policzyć?', choices: ['Grudzień 2026', 'Cały rok 2026'], interactionId: 'q1' }));
      } },
  ],
};
