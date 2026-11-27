// Legal texts: the Markdown subset they are written in (headings, paragraphs, quotes, lists, tables, bold, code, links
// shown as their text), built from escaped text only. No HTML from the file reaches the page.
import { esc } from "./dom";
import { closeDialog, openDialog } from "./dialog";

/** Inline marks over already escaped text. */
function inline(text: string): string {
  return esc(text)
    .replace(/`([^`]+)`/g, "<code>$1</code>")
    .replace(/\*\*(.+?)\*\*/g, "<b>$1</b>")
    .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1");
}

const ITEM = /^\s*(?:[-*]|\d+\.)\s+/;

function list(lines: string[]): string {
  const ordered = /^\s*\d+\./.test(lines[0]);
  const items: string[] = [];
  for (const line of lines) {
    if (ITEM.test(line)) items.push(line.replace(ITEM, ""));
    else items[items.length - 1] += ` ${line.trim()}`;
  }
  const tag = ordered ? "ol" : "ul";
  return `<${tag}>${items.map((i) => `<li>${inline(i)}</li>`).join("")}</${tag}>`;
}

const TABLE_RULE = /^\|(?:\s*:?-+:?\s*\|)+$/;

const cells = (line: string) =>
  line
    .trim()
    .replace(/^\||\|$/g, "")
    .split("|")
    .map((c) => inline(c.trim()));

/** A pipe table: a header row, its `|---|` rule, then the body rows. */
function table(lines: string[]): string {
  const head = cells(lines[0])
    .map((c) => `<th scope="col">${c}</th>`)
    .join("");
  const body = lines
    .slice(2)
    .map(
      (l) =>
        `<tr>${cells(l)
          .map((c) => `<td>${c}</td>`)
          .join("")}</tr>`,
    )
    .join("");
  return `<div class="doc-table"><table><thead><tr>${head}</tr></thead><tbody>${body}</tbody></table></div>`;
}

export function docHtml(text: string): string {
  return text
    .replace(/\r\n/g, "\n")
    .split(/\n{2,}/)
    .map((block) => block.replace(/\s+$/, ""))
    .filter((block) => block.trim())
    .map((block) => {
      const heading = /^#{1,6}\s+(.*)$/s.exec(block.trim());
      if (heading) return `<h5>${inline(heading[1])}</h5>`;
      const lines = block.split("\n");
      if (ITEM.test(lines[0])) return list(lines);
      if (lines.length > 1 && lines.every((l) => l.trim().startsWith("|")) && TABLE_RULE.test(lines[1].trim()))
        return table(lines);
      if (lines.every((l) => l.startsWith(">")))
        return `<blockquote>${inline(lines.map((l) => l.replace(/^>\s?/, "")).join(" "))}</blockquote>`;
      return `<p>${inline(lines.map((l) => l.trim()).join(" "))}</p>`;
    })
    .join("");
}

export function docDialog(title: string, version: string, text: string): void {
  openDialog(
    `<h3 id="dlgTitle">${esc(title)}</h3><div class="sub">Version ${esc(version)}</div>
    <div class="doc" tabindex="0" aria-label="${esc(title)}, full text">${docHtml(text)}</div>
    <div class="row-end"><button type="button" class="btn primary" id="docClose" data-autofocus>Close</button></div>`,
    { onEscape: closeDialog },
  );
  document.getElementById("docClose")!.onclick = closeDialog;
}
