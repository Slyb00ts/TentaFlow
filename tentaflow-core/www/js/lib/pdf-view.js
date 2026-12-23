// ===== File: lib/pdf-view.js - the pages of a PDF drawn into the page =====
//
// The browser's own viewer is missing in the mobile web views and is refused by the `object-src 'none'` policy, so the
// pages are drawn here, with scripts of the document switched off.

import { I18n } from '/js/i18n.js';

const VENDOR = '/js/vendor/pdfjs/';
const MAX_PIXELS = 16e6;
let library = null;

async function load() {
  library ??= import(`${VENDOR}pdf.min.mjs`).then((pdfjs) => { pdfjs.GlobalWorkerOptions.workerSrc = `${VENDOR}pdf.worker.min.mjs`; return pdfjs; });
  // A failed download must not refuse every later document.
  try { return await library; } catch (error) { library = null; throw error; }
}

/** Fills `host` with the pages of `bytes`, each drawn once it comes into view. Answers a function that lets go of the document. */
export async function showPdf(host, bytes) {
  const pdfjs = await load();
  const task = pdfjs.getDocument({ data: bytes.slice(), standardFontDataUrl: `${VENDOR}standard_fonts/`, wasmUrl: `${VENDOR}wasm/`, enableXfa: false });
  const pdf = await task.promise;
  const first = (await pdf.getPage(1)).getViewport({ scale: 1 });
  const pages = Array.from({ length: pdf.numPages }, (_, index) => {
    const canvas = document.createElement('canvas');
    canvas.setAttribute('role', 'img');
    canvas.setAttribute('aria-label', I18n.t('process_records.file_page', { page: index + 1, pages: pdf.numPages }));
    canvas.style.aspectRatio = `${first.width} / ${first.height}`;
    canvas.dataset.page = String(index + 1);
    return canvas;
  });
  host.replaceChildren(...pages);
  const draw = async (canvas) => {
    const page = await pdf.getPage(Number(canvas.dataset.page));
    const plain = page.getViewport({ scale: 1 });
    const wanted = (canvas.clientWidth / plain.width) * Math.min(window.devicePixelRatio || 1, 2);
    const viewport = page.getViewport({ scale: Math.min(wanted, Math.sqrt(MAX_PIXELS / (plain.width * plain.height))) });
    canvas.style.aspectRatio = `${plain.width} / ${plain.height}`;
    canvas.width = Math.round(viewport.width);
    canvas.height = Math.round(viewport.height);
    await page.render({ canvas, viewport }).promise;
    page.cleanup();
  };
  const seen = new IntersectionObserver((entries) => {
    for (const { isIntersecting, target } of entries) if (isIntersecting) { seen.unobserve(target); draw(target).catch((error) => console.error('pdf page', error)); }
  }, { rootMargin: '400px 0px' });
  for (const canvas of pages) seen.observe(canvas);
  return () => { seen.disconnect(); task.destroy(); };
}
