export default {
  id: 'daty', title: 'Dni i godziny',
  boxes: [
    { title: 'Wybór dnia', width: 4, tags: 'tf-datepicker', html: `<tf-datepicker value="2026-12-24"></tf-datepicker><p class="mu-cap" style="margin:18px 0 6px">Najbliższe</p><tf-list id="soon"></tf-list>`,
      mount(box) { box.querySelector('#soon').items = [{ id: '1', title: 'Szkolenie', sub: 'dziś o 12:00' }, { id: '2', title: 'Przegląd dawek', sub: 'we wtorek o 10:00' }, { id: '3', title: 'Odprawa zespołu', sub: 'w poniedziałek o 9:00' }]; } },
    { title: 'Kalendarz', width: 8, tags: 'tf-calendar', html: `<div id="cal" style="height:480px;overflow:auto;border-radius:14px"></div>`,
      mount(box) { const c = document.createElement('tf-calendar'); c.view = 'week'; c.date = '2026-12-23'; c.events = [['1', 'Odprawa zespołu', 'Sala 2', '21T09:00', '21T09:45', 'amber'], ['2', 'Przegląd dawek', 'Radiologia', '22T10:00', '22T11:30', 'blue'], ['3', 'Kopia zapasowa', 'serwer-1', '23T09:30', '23T10:30', 'green'], ['4', 'Szkolenie', '12 osób', '23T12:00', '23T13:30', 'purple']].map(([id, title, subtitle, s, e, color]) => ({ id, title, subtitle, start: `2026-12-${s}`, end: `2026-12-${e}`, color })); const h = box.querySelector('#cal'); h.append(c); } },
  ],
};
