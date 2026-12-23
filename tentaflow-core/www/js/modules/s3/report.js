// ===== File: modules/s3/report.js - a list saved as a file that a spreadsheet opens =====

/** One line of a CSV file. */
export function csvLine(values) {
  return values.map((v) => {
    let s = v == null ? '' : String(v);
    // A spreadsheet runs a cell that begins so as a formula, and the names of files come from strangers.
    if (/^[=+\-@\t\r]/.test(s)) s = `'${s}`;
    return /[",;\r\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
  }).join(';');
}

/** Hands the lines to the browser as a downloaded file; the mark in front makes a spreadsheet read it as UTF-8. */
export function saveText(name, lines) {
  const url = URL.createObjectURL(new Blob(['\uFEFF', lines.join('\r\n'), '\r\n'], { type: 'text/csv;charset=utf-8' }));
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 30_000);
}
