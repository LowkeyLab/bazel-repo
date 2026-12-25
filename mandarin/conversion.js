/* global document, fetch */
const form = document.querySelector("form");
const output = document.querySelector("output");
const input = document.querySelector("textarea");
const direction = document.querySelector("select");
const button = form.querySelector("button");
direction.onchange = () => {
  const reverse = direction.value === "/hanzi";
  document.querySelector('label[for="text"]').textContent = reverse
    ? "Enter lowercase pinyin without tones. Separate syllables with spaces."
    : "Enter simplified Chinese";
  input.placeholder = reverse ? "wo xiang shui jiao" : "我想睡觉";
  input.lang = reverse ? "zh-Latn" : "zh-Hans";
  button.textContent = reverse ? "Show Hanzi" : "Show readings";
  reset();
};

const panel = document.querySelector("section");
const message = document.querySelector("#status");
const retry = control("Retry", () => update(locks));
let showingDictionary = false;
let rows = [];
let locks = new Map();
let request = 0;
function setBusy(busy) {
  button.disabled = busy;
  retry.disabled = busy;
  panel.inert = busy;
  output.inert = busy;
}

function reset() {
  request++;
  rows = [];
  locks.clear();
  showingDictionary = false;
  retry.remove();
  panel.replaceChildren();
  output.replaceChildren();
  message.textContent = "";
  setBusy(false);
}
input.oninput = reset;
form.onsubmit = (event) => {
  event.preventDefault();
  update(locks);
};

function control(label, action) {
  const element = document.createElement("button");
  element.textContent = label;
  element.onclick = action;
  return element;
}

function render(changed, start, end) {
  output.replaceChildren();
  rows.forEach(([source, value, gap], index) => {
    if (source === value) {
      if (changed.has(index)) {
        const copy = document.createElement("span");
        copy.textContent = source;
        copy.className = "changed";
        output.append(copy, gap);
      } else {
        output.append(source, gap);
      }
      return;
    }
    const item = control(value, () => {
      const lock = locks.get(index);
      update(locks, lock?.start ?? index, lock?.end ?? index + 1);
    });
    if (direction.value === "/") {
      const ruby = document.createElement("ruby");
      const tone = document.createElement("rt");
      tone.textContent = value;
      ruby.append(source, tone);
      item.replaceChildren(ruby);
    }
    item.dataset.index = index;
    item.setAttribute("aria-pressed", index >= start && index < end);
    if (locks.has(index)) {
      item.classList.add("locked");
      item.title = "Locked. Select to unlock.";
    }
    if (changed.has(index)) item.classList.add("changed");
    output.append(item, gap);
  });
}

let changes = new Set();
function choices(start, end, alternatives) {
  panel.replaceChildren();
  if (start === end) return;
  const next = new Map(locks);
  if (locks.has(start)) {
    for (let i = start; i < end; i++) next.delete(i);
    panel.append(control("Unlock", () => update(next, 0, 0, start)));
    return;
  }
  if (rows.slice(start, end).some(([source, value]) => source === value))
    return;
  const joiner = direction.value === "/" ? " " : "";
  for (const values of alternatives) {
    panel.append(
      control(values.join(joiner), () => {
        values.forEach((value, i) =>
          next.set(start + i, { start, end, value }),
        );
        update(next, start, end, start);
      }),
    );
  }
  if (
    end < rows.length &&
    !locks.has(end) &&
    !rows[end - 1][2] &&
    rows[end][0] !== rows[end][1]
  ) {
    panel.append(control("Extend phrase", () => update(locks, start, end + 1)));
  }
  if (end > start + 1)
    panel.append(
      control("Shorten phrase", () => update(locks, start, end - 1)),
    );
}

async function update(next, start = 0, end = 0, focusIndex) {
  let focusTarget = document.activeElement;
  const id = ++request;
  setBusy(true);
  try {
    const response = await fetch("/correct", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        text: input.value,
        reverse: direction.value === "/hanzi",
        locks: Object.fromEntries(
          Array.from(next, ([i, lock]) => [i, lock.value]),
        ),
        selection: [start, end],
      }),
      cache: "no-store",
    });
    if (!response.ok) throw new Error();
    const [result, alternatives] = await response.json();
    if (request !== id) return;
    const fallback = response.headers.get("x-conversion-mode") === "dictionary";
    if (start === end || next !== locks || fallback !== showingDictionary) {
      changes = new Set();
      result.forEach(([, value], i) => {
        if (rows[i] && value !== rows[i][1]) changes.add(i);
      });
      rows = result;
      locks = next;
    }
    showingDictionary = fallback;
    if (fallback) message.after(retry);
    else retry.remove();
    message.textContent =
      (fallback ? "Dictionary result. Retry to use sentence context. " : "") +
      "Select a result to correct it. Underlines show locks. Yellow highlights show changes.";
    render(changes, start, end);
    choices(start, end, alternatives);
    focusTarget =
      focusIndex === undefined
        ? (panel.querySelector("button") ?? output.querySelector("button"))
        : output.querySelector(`[data-index="${focusIndex}"]`);
  } catch {
    if (request === id) {
      message.textContent = !showingDictionary
        ? "Couldn’t convert the text. Try again."
        : "Dictionary result. Couldn’t update the conversion. Try again.";
    }
  } finally {
    if (request === id) {
      setBusy(false);
      if (document.activeElement === document.body) focusTarget?.focus();
    }
  }
}
