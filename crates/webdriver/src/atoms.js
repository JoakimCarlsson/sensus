"use strict";

/** What the driver does inside of pages, in a world of its own. */
globalThis.driver = (() => {
  /** Fails with a code of WebDriver. */
  const fail = (code, message) => {
    throw new Error(`${code}: ${message}`);
  };

  /** Returns the parent of a node as it is shown. */
  const above = (node) => node.assignedSlot ?? node.parentNode ?? node.host ?? null;

  /** Reports whether a node is another one or in it as it is shown. */
  const isIn = (node, outer) => {
    for (; node; node = above(node)) {
      if (node === outer) {
        return true;
      }
    }
    return false;
  };

  /** Returns the start tag of an element for messages. */
  const show = (element) => {
    const attributes = [...element.attributes].map((one) => ` ${one.name}="${one.value}"`);
    const inner = element.childNodes.length > 0 ? "..." : "";
    const name = element.localName;
    return `<${name}${attributes.join("")}>${inner}</${name}>`;
  };

  /** Returns the size of an element, with that of what sticks out of it. */
  const hasSize = (element) => {
    const rect = element.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0) {
      return true;
    }
    const style = getComputedStyle(element);
    if (element.localName === "path" && (rect.width > 0 || rect.height > 0)) {
      return parseFloat(style.strokeWidth) > 0;
    }
    if (style.overflow === "hidden") {
      return false;
    }
    const inner = (element.shadowRoot ?? element).childNodes;
    return [...inner].some((node) =>
      node.nodeType === Node.TEXT_NODE
        ? node.data.trim() !== "" && rect.width + rect.height > 0
        : node.nodeType === Node.ELEMENT_NODE && hasSize(node));
  };

  /** Reports whether the boxes around an element hide all of it. */
  const isCut = (element) => {
    const rect = element.getBoundingClientRect();
    let position = getComputedStyle(element).position;
    for (let outer = above(element); outer; outer = above(outer)) {
      if (outer.nodeType !== Node.ELEMENT_NODE || outer === document.documentElement || outer === document.body) {
        continue;
      }
      const style = getComputedStyle(outer);
      if (position === "fixed" || (position === "absolute" && style.position === "static")) {
        continue;
      }
      position = style.position;
      if (style.overflowX === "visible" && style.overflowY === "visible") {
        continue;
      }
      const box = outer.getBoundingClientRect();
      const isBeside = rect.right < box.left || rect.bottom < box.top;
      const isAfter = rect.left >= box.right || rect.top >= box.bottom;
      const canScroll = style.overflow !== "hidden" && style.overflow !== "clip";
      if (box.width === 0 || box.height === 0 || isBeside || (isAfter && !canScroll)) {
        return true;
      }
    }
    return rect.right + scrollX <= 0 && rect.bottom + scrollY <= 0;
  };

  /** Reports whether people can see an element, or could if it were opaque. */
  const isDisplayed = (element, isAnyOpacity = false) => {
    const name = element.localName;
    if (name === "body") {
      return true;
    }
    if (name === "option" || name === "optgroup") {
      const list = element.closest("select");
      return list !== null && isDisplayed(list, isAnyOpacity);
    }
    if (name === "noscript" || (name === "input" && element.type === "hidden")) {
      return false;
    }
    const style = getComputedStyle(element);
    if (style.visibility !== "visible" || style.contentVisibility === "hidden") {
      return false;
    }
    for (let node = element; node; node = above(node)) {
      if (node.nodeType === Node.ELEMENT_NODE) {
        const own = getComputedStyle(node);
        if (own.display === "none" || (own.opacity === "0" && !isAnyOpacity)) {
          return false;
        }
        const isClosed = node.localName === "details" && !node.open && node !== element;
        if (isClosed && !element.closest("summary")) {
          return false;
        }
      }
    }
    return hasSize(element) && !isCut(element);
  };

  /** The words for boxes that do not begin a line. */
  const inlines = new Set("contents inline inline-block inline-table none table-cell table-column table-column-group".split(" "));

  /** Returns the text of a node as a style shows it. */
  const styled = (value, { whiteSpace, textTransform }) => {
    let shown = value.replace(/[\u200b\u200e\u200f]/g, "").replace(/\r\n|\r/g, "\n");
    if (whiteSpace === "normal" || whiteSpace === "nowrap") {
      shown = shown.replace(/\n/g, " ");
    }
    shown = whiteSpace.startsWith("pre") && whiteSpace !== "pre-line"
      ? shown.replace(/[ \f\t\v\u2028\u2029]/g, "\u00a0")
      : shown.replace(/[ \f\t\v\u2028\u2029]+/g, " ");
    switch (textTransform) {
      case "capitalize":
        return shown.replace(/(^|[^'_\p{L}\p{N}\p{M}])(\p{L})/gu, (_, before, letter) => before + letter.toUpperCase());
      case "uppercase":
        return shown.toUpperCase();
      case "lowercase":
        return shown.toLowerCase();
      default:
        return shown;
    }
  };

  /** Returns the nodes that are shown in an element. */
  const partsOf = (element) => {
    const slotted = element.localName === "slot" ? element.assignedNodes() : [];
    return slotted.length > 0 ? slotted : (element.shadowRoot ?? element).childNodes;
  };

  /** Adds the lines people see in an element. */
  const addLines = (element, lines) => {
    if (element.localName === "br") {
      lines.push("");
      return;
    }
    const style = getComputedStyle(element);
    const isCell = element.localName === "td";
    const isBlock = !isCell && !inlines.has(style.display);
    const breakLine = () => {
      if (isBlock && lines.at(-1).trim() !== "") {
        lines.push("");
      }
    };
    breakLine();
    let box = element;
    while (box instanceof ShadowRoot || (box?.nodeType === Node.ELEMENT_NODE && getComputedStyle(box).display === "contents")) {
      box = above(box);
    }
    const isShown = box?.nodeType === Node.ELEMENT_NODE && isDisplayed(box, true);
    for (const node of partsOf(element)) {
      if (node.nodeType === Node.ELEMENT_NODE) {
        addLines(node, lines);
      } else if (node.nodeType === Node.TEXT_NODE && isShown) {
        const own = styled(node.nodeValue, style);
        const line = lines.pop();
        lines.push(line + (line.endsWith(" ") && own.startsWith(" ") ? own.slice(1) : own));
      }
    }
    const line = lines.at(-1);
    if ((isCell || style.display === "table-cell") && line && !line.endsWith(" ")) {
      lines[lines.length - 1] += " ";
    }
    breakLine();
  };

  /** Returns the text people see in an element. */
  const text = (element) => {
    if (element.localName === "title") {
      return element.textContent.trim();
    }
    const lines = [""];
    addLines(element, lines);
    const trim = (line) => line.replace(/^[^\S\xa0]+|[^\S\xa0]+$/g, "");
    return trim(lines.map(trim).join("\n")).replace(/\xa0/g, " ");
  };

  /** Finds elements by what is written in links. */
  const links = (root, wanted, isPart) =>
    [...root.querySelectorAll("a")].filter((link) => {
      const own = text(link).trim();
      return isPart ? own.includes(wanted) : own === wanted.trim();
    });

  /** Finds nodes with an expression. */
  const evaluate = (root, value) => {
    let found;
    try {
      const kind = XPathResult.ORDERED_NODE_SNAPSHOT_TYPE;
      found = document.evaluate(value, root, null, kind, null);
    } catch (error) {
      const code = error.name === "NamespaceError" ? "unknown error" : "invalid selector";
      fail(code, `Unable to locate an element with the xpath expression ${value}: ${error}`);
    }
    return Array.from({ length: found.snapshotLength }, (_, at) => found.snapshotItem(at));
  };

  /** Finds elements in a document, element or shadow root. */
  const find = (root, using, value, isMany) => {
    const from = root ?? document;
    let found;
    if (using === "xpath") {
      found = evaluate(from, value);
      if (found.some((node) => node.nodeType !== Node.ELEMENT_NODE)) {
        fail("invalid selector", `The result of the xpath expression "${value}" is not an element.`);
      }
    } else if (using === "link text" || using === "partial link text") {
      found = links(from, value, using === "partial link text");
    } else if (using === "tag name" && from.getElementsByTagName) {
      if (value === "") {
        fail("invalid selector", "An invalid or illegal selector was specified");
      }
      found = [...from.getElementsByTagName(value)];
    } else {
      try {
        found = [...from.querySelectorAll(value)];
      } catch {
        fail("invalid selector", `An invalid or illegal selector was specified: ${value}`);
      }
    }
    return isMany ? found : found.slice(0, 1);
  };

  /** Reports whether a point is in the part of the page that is shown. */
  const isInView = (rect) =>
    rect.left >= 0 && rect.top >= 0 && rect.right <= innerWidth && rect.bottom <= innerHeight;

  /** Brings an element into view. */
  const reveal = (element) => {
    if (!isInView(element.getBoundingClientRect())) {
      element.scrollIntoView({ behavior: "instant", block: "end", inline: "nearest" });
    }
  };

  /** Returns the middle of the part of an element that is in view. */
  const middle = (element) => {
    const rects = [...element.getClientRects()];
    const rect = rects.find((one) => one.width > 0 && one.height > 0) ?? rects[0];
    if (!rect) {
      return null;
    }
    const [left, right] = [Math.max(0, rect.left), Math.min(innerWidth, rect.right)];
    const [top, bottom] = [Math.max(0, rect.top), Math.min(innerHeight, rect.bottom)];
    return [(left + right) / 2, (top + bottom) / 2, right > left && bottom > top];
  };

  /** Returns the place of an element for pointers that are moved to it. */
  const center = (element) => {
    if (!(element instanceof Element)) {
      fail("no such element", "the origin is not an element");
    }
    const place = middle(element);
    if (!place) {
      const rect = element.getBoundingClientRect();
      return [Math.floor(rect.x + rect.width / 2), Math.floor(rect.y + rect.height / 2)];
    }
    return [Math.floor(place[0]), Math.floor(place[1])];
  };

  /** Brings an element into view if no part of it is. */
  const approach = (element) => {
    if (element instanceof Element && !middle(element)?.[2]) {
      element.scrollIntoView({ behavior: "instant", block: "center", inline: "center" });
    }
  };

  /** Returns the middle of the part of an element nothing around it cuts off. */
  const uncut = (element) => {
    let { left, top, right, bottom } = element.getBoundingClientRect();
    for (let outer = above(element); outer; outer = above(outer)) {
      if (outer.nodeType === Node.ELEMENT_NODE && getComputedStyle(outer).overflow !== "visible") {
        const box = outer.getBoundingClientRect();
        const start = [box.left + outer.clientLeft, box.top + outer.clientTop];
        [left, top] = [Math.max(left, start[0]), Math.max(top, start[1])];
        right = Math.min(right, start[0] + outer.clientWidth);
        bottom = Math.min(bottom, start[1] + outer.clientHeight);
      }
    }
    [left, right] = [Math.max(0, left), Math.min(innerWidth, right)];
    [top, bottom] = [Math.max(0, top), Math.min(innerHeight, bottom)];
    return [(left + right) / 2, (top + bottom) / 2, right > left && bottom > top];
  };

  /** Chooses an option as a click on it does. */
  const choose = (option) => {
    const list = option.closest("select");
    if (!list) {
      fail("element not interactable", "the option is in no list");
    }
    if (option.disabled || list.disabled || option.closest("optgroup")?.disabled) {
      return;
    }
    const press = (target, kind) =>
      target.dispatchEvent(new MouseEvent(kind, { bubbles: true, cancelable: true, composed: true, view: window }));
    const target = list.multiple ? option : list;
    for (const kind of ["mouseover", "mousemove", "mousedown"]) {
      press(target, kind);
    }
    list.focus();
    const before = option.selected;
    if (list.multiple) {
      option.selected = !before;
    } else {
      option.selected = true;
    }
    if (option.selected !== before) {
      list.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
      list.dispatchEvent(new Event("change", { bubbles: true }));
    }
    press(target, "mouseup");
    press(target, "click");
  };

  /** Returns what is at a place, an element or what covers it. */
  const hitAt = (element, [x, y]) => {
    let hit = document.elementFromPoint(x, y);
    while (hit?.shadowRoot) {
      const inner = hit.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === hit) {
        break;
      }
      hit = inner;
    }
    const own = element.getRootNode().elementFromPoint?.(x, y);
    return isIn(own, element) ? own : hit;
  };

  /** Returns where to click on an element, or nothing if that was done. */
  const clickPoint = (element) => {
    if (element.localName === "option") {
      reveal(element.closest("select") ?? element);
      if (!isDisplayed(element, true)) {
        fail("element not interactable", "the element has no size and location");
      }
      choose(element);
      return null;
    }
    if (element.localName === "input" && element.type === "file") {
      fail("invalid argument", "an element for files cannot be clicked");
    }
    if (!isDisplayed(element, true)) {
      fail("element not interactable", "element not interactable");
    }
    let place = middle(element);
    let hit = place?.[2] ? hitAt(element, place) : null;
    if (!isIn(hit, element)) {
      element.scrollIntoView({ behavior: "instant", block: "center", inline: "center" });
      place = middle(element);
      if (!place?.[2]) {
        fail("element not interactable", "element not interactable");
      }
      hit = hitAt(element, place);
      if (!isIn(hit, element)) {
        const part = uncut(element);
        const other = part[2] ? hitAt(element, part) : null;
        [place, hit] = isIn(other, element) ? [part, other] : [place, hit];
      }
    }
    const [x, y] = place;
    if (!isIn(hit, element)) {
      const other = hit ? ` Other element would receive the click: ${show(hit)}` : "";
      const spot = `(${Math.floor(x)}, ${Math.floor(y)})`;
      fail("element click intercepted", `Element ${show(element)} is not clickable at point ${spot}.${other}`);
    }
    return [x, y];
  };

  /** The attributes that are there or not. */
  const flags = new Set(("allowfullscreen allowpaymentrequest allowusermedia async autofocus autoplay checked "
    + "compact complete controls declare default defaultchecked defaultselected defer disabled ended "
    + "formnovalidate hidden indeterminate iscontenteditable ismap itemscope loop multiple muted nohref "
    + "nomodule noresize noshade novalidate nowrap open paused playsinline pubdate readonly required reversed "
    + "scoped seamless seeking selected truespeed typemustmatch willvalidate").split(" "));

  /** Returns an attribute. */
  const attribute = (element, name) => {
    const value = element.getAttribute(name);
    return value !== null && flags.has(name.toLowerCase()) ? "true" : value;
  };

  /** Returns a member of an element. */
  const property = (element, name) => element[name] ?? null;

  /** Returns a computed style. */
  const css = (element, name) => getComputedStyle(element).getPropertyValue(name);

  /** Returns where an element is on the page. */
  const rect = (element) => {
    const own = element.getBoundingClientRect();
    return { x: own.x + scrollX, y: own.y + scrollY, width: own.width, height: own.height };
  };

  /** Brings an element into view and returns the part of it that is shown. */
  const picture = (element) => {
    reveal(element);
    const own = element.getBoundingClientRect();
    const [x, y] = [Math.max(own.left, 0), Math.max(own.top, 0)];
    return {
      x,
      y,
      width: Math.min(own.right, innerWidth) - x,
      height: Math.min(own.bottom, innerHeight) - y,
    };
  };

  /** Reports whether an element can be used. */
  const isEnabled = (element) => {
    const isForm = element.ownerDocument.contentType !== "text/html" && element.namespaceURI !== document.documentElement.namespaceURI;
    if (element.ownerDocument.contentType === "text/xml" || isForm) {
      return false;
    }
    const list = /^(option|optgroup)$/.test(element.localName) ? element.closest("select") : null;
    return !element.matches(":disabled") && !list?.disabled;
  };

  /** Reports whether an element is chosen. */
  const isSelected = (element) => {
    if (element.localName === "option") {
      return element.selected;
    }
    const isBox = element.localName === "input" && /^(checkbox|radio)$/.test(element.type);
    return isBox && element.checked;
  };

  /** The controls for text whose value is set at once. */
  const isSetAtOnce = (element) =>
    element.localName === "input"
    && /^(color|date|datetime-local|month|range|time|week)$/.test(element.type);

  /** Puts the caret at the end of what can be edited. */
  const goToEnd = (element) => {
    if (element.isContentEditable) {
      const selection = getSelection();
      selection.selectAllChildren(element);
      selection.collapseToEnd();
      return;
    }
    const end = element.value?.length;
    try {
      element.setSelectionRange(end, end);
    } catch {
      element.value = element.value;
    }
  };

  /** Makes an element ready for keys. Says how it takes them. */
  const type = (element, typed, isStrict) => {
    if (element.localName === "input" && element.type === "file") {
      if (isStrict) {
        if (!isDisplayed(element)) {
          fail("element not interactable", "element not interactable");
        }
        element.focus();
      }
      if (typed.includes("\n") && !element.multiple) {
        fail("invalid argument", "the element can not hold multiple files");
      }
      return "files";
    }
    reveal(element);
    const root = element.getRootNode();
    const isBody = element === document.body || element === document.documentElement;
    if (!isBody && !isDisplayed(element, true)) {
      fail("element not interactable", "element not interactable");
    }
    if (isSetAtOnce(element)) {
      if (element.disabled || element.readOnly) {
        fail("element not interactable", "element not interactable");
      }
      element.focus();
      const before = element.value;
      element.value = typed;
      if (element.value !== before) {
        element.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
        element.dispatchEvent(new Event("change", { bubbles: true }));
      }
      return "done";
    }
    if (root.activeElement !== element && !isIn(document.activeElement, element)) {
      element.focus();
      const active = root.activeElement;
      if (!isBody && active !== element && !isIn(document.activeElement, element) && !element.isContentEditable) {
        fail("element not interactable", "element not interactable");
      }
      goToEnd(element);
    }
    return "keys";
  };

  /** Empties an element that can be edited. */
  const clear = (element) => {
    const isText = element.localName === "textarea"
      || (element.localName === "input"
        && !/^(button|checkbox|hidden|image|radio|reset|submit)$/.test(element.type));
    const isEdited = element.isContentEditable || document.designMode === "on";
    if (!isText && !isEdited) {
      fail("invalid element state", "the element cannot be edited");
    }
    if (isText && (element.matches(":disabled") || element.readOnly)) {
      fail("invalid element state", "the element is read-only or disabled");
    }
    reveal(element);
    if (!isDisplayed(element) || !middle(element)?.[2]) {
      fail("element not interactable", "element not interactable");
    }
    if (isText) {
      if (element.value === "" && !(element.validity.badInput)) {
        return;
      }
      element.focus();
      element.value = "";
      element.dispatchEvent(new Event("change", { bubbles: true }));
    } else {
      if (element.innerHTML === "") {
        return;
      }
      element.focus();
      element.innerHTML = "";
    }
    element.blur();
  };

  /** Checks an element that gets files. */
  const checkFiles = (element, count) => {
    const refuse = (why) => fail("unable to set file input", why);
    if (!(element instanceof HTMLInputElement)) {
      if (element instanceof Element) {
        refuse("the element is not an input");
      }
      fail("no such element", "the node is not an element");
    }
    if (element.type !== "file") {
      refuse("the input is not one for files");
    }
    if (element.disabled) {
      refuse("the input is disabled");
    }
    if (count > 1 && !element.multiple) {
      refuse("the input can not hold multiple files");
    }
    if (count > 0) {
      return;
    }
    if (element.files.length === 0) {
      element.dispatchEvent(new Event("cancel", { bubbles: true }));
      return;
    }
    element.files = new DataTransfer().files;
    element.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
    element.dispatchEvent(new Event("change", { bubbles: true }));
  };

  /** Returns the window of a frame. */
  const frame = (wanted) => {
    if (typeof wanted === "number") {
      return window[wanted] ?? fail("no such frame", "there is no frame with this number");
    }
    if (!/^i?frame$/.test(wanted.localName) || !wanted.contentWindow) {
      fail("no such frame", "element is not a frame");
    }
    return wanted.contentWindow;
  };

  /** Returns the element that has the focus. */
  const active = () => {
    const found = document.activeElement;
    const isThere = found && (document.body || found !== document.documentElement);
    return isThere ? found : fail("no such element", "no element has the focus");
  };

  /** The roles elements have without saying so. */
  const roles = {
    address: "group", article: "article", aside: "complementary", blockquote: "blockquote", button: "button",
    caption: "caption", code: "code", datalist: "listbox", dd: "definition", del: "deletion", details: "group",
    dfn: "term", dialog: "dialog", dt: "term", em: "emphasis", fieldset: "group", figure: "figure",
    h1: "heading", h2: "heading", h3: "heading", h4: "heading", h5: "heading", h6: "heading", hr: "separator",
    html: "document", iframe: "Iframe", ins: "insertion", legend: "legend", li: "listitem", main: "main", mark: "mark",
    math: "math", menu: "list", meter: "meter", nav: "navigation", ol: "list", optgroup: "group",
    option: "option", output: "status", p: "paragraph", progress: "progressbar", search: "search",
    strong: "strong", sub: "subscript", sup: "superscript", svg: "image", table: "table", tbody: "rowgroup",
    textarea: "textbox", tfoot: "rowgroup", thead: "rowgroup", time: "time", tr: "row", ul: "list",
  };
  /** The roles of inputs. */
  const inputs = {
    button: "button", checkbox: "checkbox", email: "textbox", image: "button", number: "spinbutton",
    radio: "radio", range: "slider", reset: "button", search: "searchbox", submit: "button", tel: "textbox",
    text: "textbox", url: "textbox", password: "textbox", file: "button", color: "ColorWell",
  };

  /** Returns the role of an element. */
  const role = (element) => {
    const given = element.getAttribute("role")?.trim().split(/\s+/)[0];
    if (given) {
      return { presentation: "none", img: "image" }[given] ?? given;
    }
    const name = element.localName;
    const isNamed = element.hasAttribute("aria-label") || element.hasAttribute("aria-labelledby") || element.title !== "";
    switch (name) {
      case "a":
      case "area":
        return element.hasAttribute("href") ? "link" : "generic";
      case "img":
        return element.getAttribute("alt") === "" ? "none" : "image";
      case "input":
        return element.list && inputs[element.type] === "textbox" ? "combobox" : inputs[element.type] ?? "textbox";
      case "select":
        return element.multiple || element.size > 1 ? "listbox" : "combobox";
      case "section":
        return isNamed ? "region" : "generic";
      case "form":
        return isNamed ? "form" : "generic";
      case "header":
      case "footer":
        if (element.closest("article, aside, main, nav, section")) {
          return "generic";
        }
        return name === "header" ? "banner" : "contentinfo";
      case "th":
        return element.scope === "row" ? "rowheader" : "columnheader";
      case "td":
        return element.closest("[role=grid], [role=treegrid]") ? "gridcell" : "cell";
      case "summary":
        return "DisclosureTriangle";
      default:
        return roles[name] ?? "generic";
    }
  };

  /** The roles that are named by what is in them. */
  const byContent = new Set(("button cell checkbox columnheader gridcell heading link menuitem menuitemcheckbox "
    + "menuitemradio option radio row rowheader switch tab tooltip treeitem DisclosureTriangle").split(" "));

  /** Returns what a control for text or a choice holds. */
  const valueOf = (element) => {
    if (element.localName === "select") {
      return [...element.selectedOptions].map((option) => option.label).join(" ");
    }
    return element.value ?? element.textContent;
  };

  /** Returns the name an element gives itself, without what others say. */
  const ownName = (element, seen) => {
    const kind = element.localName;
    if (kind === "input" && /^(button|submit|reset)$/.test(element.type)) {
      return element.value || { submit: "Submit", reset: "Reset" }[element.type] || "";
    }
    if (element.labels?.length > 0) {
      return [...element.labels].map((one) => named(one, seen, true)).filter(Boolean).join(" ");
    }
    if (/^(img|area)$/.test(kind) || (kind === "input" && element.type === "image")) {
      return element.alt;
    }
    const inner = { fieldset: "legend", table: "caption", figure: "figcaption", svg: "title" }[kind];
    const part = inner && [...element.children].find((child) => child.localName === inner);
    return part ? named(part, seen, true) : "";
  };

  /** Returns a text without space around it; that which does not break stays. */
  const trimmed = (text) => text.replace(/^[ \t\n\r\f]+|[ \t\n\r\f]+$/g, "");

  /** Returns the name of an element. */
  const named = (element, seen = new Set(), isPart = false) => {
    if (seen.has(element)) {
      return "";
    }
    seen.add(element);
    const ids = element.getAttribute("aria-labelledby")?.trim();
    if (ids && !(isPart && seen.isLabel)) {
      const root = element.getRootNode();
      const labels = ids.split(/\s+/).map((id) => root.getElementById?.(id)).filter(Boolean);
      if (labels.length > 0) {
        const inner = labels.map((label) => {
          const others = new Set(label === element ? [] : [element]);
          others.isLabel = true;
          return named(label, others, true);
        });
        return inner.join(" ").trim();
      }
    }
    const label = element.getAttribute("aria-label")?.trim();
    if (label) {
      return label;
    }
    const own = role(element);
    if (isPart && /^(textbox|searchbox|combobox|listbox|slider|spinbutton)$/.test(own)) {
      return valueOf(element);
    }
    const isBare = own === "none" && element.localName !== "img";
    const name = isBare ? "" : trimmed(ownName(element, seen));
    if (name) {
      return name;
    }
    if (byContent.has(own) || isPart) {
      const content = trimmed(inside(element, seen).replace(/[ \t\n\r\f]+/g, " "));
      if (content) {
        return content;
      }
    }
    return (element.getAttribute("title") || element.getAttribute("placeholder")
      || element.getAttribute("aria-placeholder") || "").trim();
  };

  /** Returns the names of all that is in an element. */
  const inside = (element, seen) => {
    const part = (place) => {
      const { content } = getComputedStyle(element, place);
      return /^".*"$/s.test(content) ? JSON.parse(content.replace(/\n/g, " ")) : "";
    };
    const nodes = element.localName === "slot" ? element.assignedNodes() : [];
    const all = nodes.length > 0 ? nodes : (element.shadowRoot ?? element).childNodes;
    const texts = [...all].map((node) => {
      if (node.nodeType === Node.TEXT_NODE) {
        return node.data;
      }
      if (node.nodeType !== Node.ELEMENT_NODE || isHidden(node)) {
        return "";
      }
      const text = named(node, seen, true);
      return /^inline/.test(getComputedStyle(node).display) ? text : ` ${text} `;
    });
    return part("::before") + texts.join("") + part("::after");
  };

  /** Reports whether an element is left out for people who cannot see. */
  const isHidden = (element) => {
    if (element.getAttribute("aria-hidden") === "true") {
      return true;
    }
    const style = getComputedStyle(element);
    return style.display === "none" || style.visibility !== "visible";
  };

  /** Finds elements by role and name. */
  const byRole = (start, wanted) => {
    const found = [];
    const walk = (node, isOff) => {
      const isElement = node.nodeType === Node.ELEMENT_NODE;
      const isGone = isOff || (isElement && (node.getAttribute("aria-hidden") === "true"
        || getComputedStyle(node).display === "none"));
      if (isGone) {
        return;
      }
      if (isElement && getComputedStyle(node).visibility === "visible") {
        const own = role(node);
        const isRole = !wanted.role || own === ({ img: "image", presentation: "none" }[wanted.role] ?? wanted.role);
        if (isRole && own !== "none" && (wanted.name === undefined || named(node) === wanted.name)) {
          found.push(node);
        }
      }
      if (node.shadowRoot) {
        walk(node.shadowRoot, false);
      }
      for (const child of node.children ?? []) {
        walk(child, false);
      }
    };
    walk(start, false);
    return found;
  };

  /** Finds the innermost elements with a text. */
  const byText = (node, locator, depth) => {
    if (node instanceof DocumentFragment || node instanceof Document) {
      return [...node.children].flatMap((child) => byText(child, locator, depth));
    }
    if (!(node instanceof HTMLElement)) {
      return [];
    }
    const fold = (text) => (locator.ignoreCase ? text.toUpperCase() : text);
    const [own, wanted] = [fold(node.innerText), fold(locator.value)];
    if (!own.includes(wanted)) {
      return [];
    }
    const children = depth > 0 ? [...node.children] : [];
    const inner = children.flatMap((child) => byText(child, locator, depth - 1));
    if (inner.length > 0) {
      return inner;
    }
    return locator.matchType === "partial" || own === wanted ? [node] : [];
  };

  /** Finds nodes for WebDriver BiDi. */
  const locate = (locator, most, ...given) => {
    const starts = given.length > 0 ? given : [document];
    const find = {
      css: (start) => {
        const isFine = start instanceof HTMLElement || start instanceof Document
          || start instanceof DocumentFragment || start instanceof SVGElement;
        if (!isFine) {
          fail("invalid argument", "startNodes in css selector should be HTMLElement, SVGElement or Document or DocumentFragment");
        }
        try {
          return [...start.querySelectorAll(locator.value)];
        } catch {
          return fail("invalid selector", `Not valid selector ${locator.value}`);
        }
      },
      xpath: (start) => evaluate(start, locator.value),
      innerText: (start) => byText(start, locator, locator.maxDepth ?? 1000),
      accessibility: (start) => byRole(start, locator.value),
    }[locator.type];
    const found = [...new Set(starts.flatMap(find))];
    return most > 0 ? found.slice(0, most) : found;
  };

  return {
    active,
    attribute,
    center,
    checkFiles,
    clear,
    clickPoint,
    css,
    find,
    frame,
    isDisplayed,
    isEnabled,
    isSelected,
    label: (element) => named(element),
    locate,
    picture,
    property,
    rect,
    approach,
    role,
    text,
    type,
    /** Returns the name of the tag of an element. */
    tag: (element) => element.tagName.toLowerCase(),
    /** Returns the size of the window. */
    size: () => [innerWidth, innerHeight],
    /** Returns the markup of the document. */
    source: () => document.documentElement.outerHTML,
    /** Returns the title of the document. */
    title: () => document.title,
    /** Returns the address of the document. */
    url: () => document.URL,
    /** Returns values as they are. */
    all: (...values) => values,
    /** Returns a value as it is. */
    same: (value) => value,
    /** Returns the part of the page that is shown, or all of it. */
    area: (isWhole) => {
      const root = document.documentElement;
      const view = visualViewport;
      return isWhole
        ? { x: 0, y: 0, width: root.scrollWidth, height: root.scrollHeight }
        : { x: view.pageLeft, y: view.pageTop, width: view.width, height: view.height };
    },
    /** Returns where an element is in the window. */
    box: (element) => {
      if (!(element instanceof Element)) {
        fail("no such element", "the node is not an element");
      }
      const { x, y, width, height } = element.getBoundingClientRect();
      return { x, y, width, height };
    },
  };
})();
