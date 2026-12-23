// ===== File: modules/project-service/steps.js - the window of one step with a service report =====
//
// No step is taken with a single click: every one opens a window with a place for a message to the
// other side, and says what the step changes.

import { openFormWindow } from '/js/lib/actions/form-window.js';
import { buildField } from '/js/lib/actions/fields.js';
import { T, errorText } from './words.js';
import { categoryChoice, createFiles } from './parts.js';

/** `text` is what the step asks for; `needed` when it means nothing without it. */
const STEPS = {
  receive: { icon: 'inbox' },
  start: { icon: 'play' },
  undo_start: { icon: 'undo' },
  take_over: { icon: 'users' },
  workaround: { icon: 'arrow-right', needed: true, files: true },
  repair: { icon: 'check', needed: true, files: true },
  wait: { icon: 'message', needed: true, files: true },
  outside: { icon: 'external-link', files: true },
  answer: { icon: 'send', files: true },
  category: { icon: 'edit' },
  accept: { icon: 'check' },
  reject: { icon: 'x', needed: true, files: true },
  withdraw: { icon: 'trash', needed: true, danger: true },
};

export const stepIcon = (step) => STEPS[step].icon;

/** The name of a step as this side would say it. */
export function stepLabel(step, info, side) {
  if (step === 'category' && !info.category) return T('step.category_first.label');
  if (step === 'answer' && !side.customer) return T('step.answer_told.label');
  if (info.outside && (step === 'accept' || step === 'reject')) return T(`step.${step}_outside.label`);
  return T(`step.${step}.label`);
}

/** The key of the texts of a window; the same step reads differently from each side. */
function wordsOf(step, info, side) {
  if (step === 'category' && !info.category) return 'category_first';
  if (step === 'answer' && !side.customer) return 'answer_told';
  if (info.outside && (step === 'accept' || step === 'reject')) return `${step}_outside`;
  return step;
}

export function openStepWindow(ctx, info, step, anchor = null) {
  const { icon, files: takesFiles, danger } = STEPS[step];
  const words = wordsOf(step, info, ctx.side);
  const judges = step === 'category' || (step === 'accept' && !info.category);
  const needed = STEPS[step].needed || (step === 'category' && Boolean(info.category));
  const sections = [];
  const fields = [];
  const place = (field) => { fields.push(field); sections.push(field.el); };

  const choice = judges ? categoryChoice({ exclude: info.category }) : null;
  if (choice) sections.push(choice);
  if (step === 'outside') {
    place(buildField({ key: 'element', label: T('step.outside.element'), hint: T('step.outside.element_hint'), kind: 'text', required: true, maxLength: 200 }));
  }
  const text = buildField({ key: 'text', label: T(`step.${words}.text`), kind: 'area', required: needed, maxLength: 10000 });
  place(text);
  const files = takesFiles ? createFiles(ctx) : null;
  if (files) {
    sections.push(files.el);
    text.el.addEventListener('paste', files.takePasted);
  }

  const win = openFormWindow({
    title: stepLabel(step, info, ctx.side),
    icon, anchor, sections, fields,
    subject: T('subject', { no: info.reportNo, title: info.title }),
    note: { tone: 'info', text: T(`step.${words}.note`, { name: info.repairer }) },
    submitLabel: T(`step.${words}.submit`),
    submitVariant: danger ? 'danger-solid' : 'primary',
    submitIcon: icon,
    canSubmit: () => !(choice && !choice.value) && !files?.busy(),
    collect: () => ({
      text: text.read(),
      element: fields.find((field) => field.key === 'element')?.read() ?? '',
      category: choice?.value || null,
      attachmentsJson: JSON.stringify(files?.read() ?? []),
    }),
    onSubmit: async (values) => {
      const answer = await ctx.api.one('projectStudioServiceReportStepRequest', { projectId: ctx.projectId, reportId: info.reportId, step, ...values });
      files?.sent();
      ctx.changed(answer);
      return { message: T('saved') };
    },
    errorMessage: (error) => {
      // Somebody else has moved the report on: the screen under the window catches up.
      if (error?.reason?.code === 'service_step_passed') ctx.refresh();
      return errorText(error);
    },
  });
  if (files) win.addEventListener('closing', () => files.stop());
  return win;
}
