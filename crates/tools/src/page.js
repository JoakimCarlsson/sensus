/**
 * The part of the tools that runs in a world of its own next to a page: it
 * finds elements, names them, lists them and changes fields. It defines
 * `globalThis.sensus`, which takes a command `{op, ...}` and returns its result.
 */
(() => {
    'use strict';
    const ids = new WeakMap();
    const nodes = new Map();
    let next = 1;

    /** Roles of elements by tag, where the tag alone says it. */
    const TAGS = {
        BUTTON: 'button', SUMMARY: 'button', TEXTAREA: 'textbox', NAV: 'navigation',
        MAIN: 'main', ASIDE: 'complementary', HEADER: 'banner', FOOTER: 'contentinfo',
        H1: 'heading', H2: 'heading', H3: 'heading', H4: 'heading', H5: 'heading',
        H6: 'heading', UL: 'list', OL: 'list', LI: 'listitem', TABLE: 'table', TR: 'row',
        TD: 'cell', TH: 'columnheader', FORM: 'form', OPTION: 'option', IFRAME: 'iframe',
        DIALOG: 'dialog', PROGRESS: 'progressbar',
    };
    /** Roles of `input` elements by type; other types are text fields. */
    const INPUTS = {
        button: 'button', submit: 'button', reset: 'button', image: 'button',
        checkbox: 'checkbox', radio: 'radio', range: 'slider', number: 'spinbutton',
        search: 'searchbox', file: 'button',
    };
    /** Roles that are used rather than read. */
    const ACTIVE = new Set([
        'button', 'link', 'textbox', 'searchbox', 'checkbox', 'radio', 'combobox', 'listbox',
        'slider', 'spinbutton', 'tab', 'menuitem', 'switch', 'option',
    ]);
    /** Roles that take their name from what is in them. */
    const NAMED_BY_CONTENT = new Set([
        'button', 'link', 'heading', 'tab', 'menuitem', 'option', 'cell', 'columnheader', 'switch',
    ]);

    /** Joins runs of white space and cuts a text to a length. */
    const tidy = (text, most = 160) => String(text ?? '').replace(/\s+/g, ' ').trim().slice(0, most);

    /**
     * Returns the role of an element.
     * @param {Element} element
     * @returns {string} The role, or an empty text.
     */
    const roleOf = (element) => {
        const given = element.getAttribute('role');
        if (given) return given.split(/\s+/)[0];
        const tag = element.tagName;
        if (tag === 'A' || tag === 'AREA') return element.hasAttribute('href') ? 'link' : '';
        if (tag === 'INPUT') return element.type === 'hidden' ? '' : INPUTS[element.type] ?? 'textbox';
        if (tag === 'SELECT') return element.multiple || element.size > 1 ? 'listbox' : 'combobox';
        if (tag === 'IMG') return element.getAttribute('alt') === '' ? '' : 'img';
        if (element.isContentEditable && !element.parentElement?.isContentEditable) return 'textbox';
        return TAGS[tag] ?? '';
    };

    /**
     * Returns the accessible name of an element.
     * @param {Element} element
     * @param {string} role Its role.
     * @returns {string}
     */
    const nameOf = (element, role = roleOf(element)) => {
        const root = element.getRootNode();
        const referred = element.getAttribute('aria-labelledby');
        if (referred) {
            const texts = referred.split(/\s+/).map((id) => root.getElementById?.(id)?.textContent);
            const name = tidy(texts.join(' '));
            if (name) return name;
        }
        const label = tidy(element.getAttribute('aria-label'));
        if (label) return label;
        if (element.labels?.length) {
            const name = tidy([...element.labels].map(labelText).join(' '));
            if (name) return name;
        }
        const tag = element.tagName;
        if (tag === 'INPUT' && ['button', 'submit', 'reset'].includes(element.type)) {
            return tidy(element.value) || (element.type === 'reset' ? 'Reset' : 'Submit');
        }
        if (tag === 'IMG' || tag === 'AREA' || tag === 'INPUT' && element.type === 'image') {
            return tidy(element.getAttribute('alt') || element.getAttribute('title'));
        }
        if (NAMED_BY_CONTENT.has(role)) {
            const name = tidy(contentText(element));
            if (name) return name;
        }
        return tidy(element.getAttribute('placeholder') || element.getAttribute('title'));
    };

    /** Returns the text of a label without that of the control in it. */
    const labelText = (label) => [...label.childNodes]
        .filter((node) => !['SELECT', 'TEXTAREA', 'INPUT'].includes(node.nodeName))
        .map((node) => node.textContent).join(' ');

    /** Returns the nodes that are shown in place of the children of a node. */
    const childrenOf = (node) => {
        if (node.shadowRoot) return node.shadowRoot.childNodes;
        if (node.tagName === 'SLOT') {
            const assigned = node.assignedNodes();
            if (assigned.length) return assigned;
        }
        return node.childNodes;
    };

    /** Returns the text that is shown in an element. */
    const contentText = (element) => {
        let text = '';
        for (const node of childrenOf(element)) {
            if (node.nodeType === 3) text += node.data;
            else if (node.nodeType === 1 && !isGone(node)) {
                text += node.tagName === 'IMG' ? ` ${node.alt} ` : contentText(node);
            }
        }
        return text;
    };

    /** Reports whether an element and all in it are not shown. */
    const isGone = (element) => ['SCRIPT', 'STYLE', 'TEMPLATE', 'NOSCRIPT', 'HEAD'].includes(element.tagName)
        || element.getAttribute('aria-hidden') === 'true'
        || getComputedStyle(element).display === 'none';

    /** Reports whether an element that is not gone can be seen. */
    const isSeen = (element) => getComputedStyle(element).visibility === 'visible';

    /**
     * Calls `visit` for each element that is shown, outer ones first, with how
     * deep it is among those `visit` returned true for, and `write` for text.
     */
    const walk = (node, depth, visit, write) => {
        for (const child of childrenOf(node)) {
            if (child.nodeType === 3) write?.(child, depth);
            if (child.nodeType !== 1 || isGone(child)) continue;
            const deeper = isSeen(child) && visit(child, depth) ? depth + 1 : depth;
            walk(child, deeper, visit, write);
        }
    };

    /** Returns the ref of an element, giving it one if it has none. */
    const refOf = (element) => {
        let id = ids.get(element);
        if (id === undefined) {
            id = `e${next++}`;
            ids.set(element, id);
            nodes.set(id, element);
        }
        return id;
    };

    /**
     * Returns the element of a ref.
     * @throws {Error} When it is gone.
     */
    const node = (id) => {
        const element = nodes.get(id);
        if (!element?.isConnected) {
            throw new Error(`Stale or unknown ref ${id}. Call tree or elements again.`);
        }
        return element;
    };

    /** Reports whether an element is one that is used. */
    const isActive = (element, role) => ACTIVE.has(role) || element.hasAttribute('onclick')
        || element.hasAttribute('tabindex') && element.tabIndex >= 0;

    /** Describes an element on one line. */
    const describe = (element, role = roleOf(element)) => {
        let line = `${refOf(element)} ${role || element.tagName.toLowerCase()} ${JSON.stringify(nameOf(element, role))}`;
        if (element.type === 'password') line += ' type=password';
        if (element.type === 'file') line += ' type=file';
        if (element.checked) line += ' [checked]';
        if (element.disabled) line += ' [disabled]';
        if (element.tagName === 'SELECT') {
            line += ` options=${[...element.options].slice(0, 50).map((own) => JSON.stringify(own.value)).join(',')}`;
        }
        return line;
    };

    /** Returns the lines of the page as a tree of what has a role and of text. */
    const tree = () => {
        const lines = [];
        walk(document, 0, (element, depth) => {
            const role = roleOf(element);
            if (!role && !isActive(element, role)) return false;
            const name = nameOf(element, role);
            if (!name && !isActive(element, role) && role !== 'iframe' && !element.firstElementChild) return false;
            lines.push('  '.repeat(Math.min(depth, 20)) + describe(element, role));
            return true;
        }, (text, depth) => {
            const shown = tidy(text.data, 400);
            const parent = text.parentElement ?? text.getRootNode().host;
            if (!shown || !parent || !isSeen(parent)) return;
            if (NAMED_BY_CONTENT.has(roleOf(parent)) || parent.tagName === 'LABEL') return;
            lines.push('  '.repeat(Math.min(depth, 20)) + `text ${JSON.stringify(shown)}`);
        });
        return lines;
    };

    /** Returns the lines of the controls of the page. */
    const elements = () => {
        const lines = [];
        walk(document, 0, (element) => {
            const role = roleOf(element);
            if (isActive(element, role) && !element.disabled) lines.push(describe(element, role));
            return false;
        });
        return lines;
    };

    /** Returns the lines of the forms of the page and their controls. */
    const forms = () => {
        const groups = new Map();
        walk(document, 0, (element) => {
            if (element.tagName === 'FORM') {
                if (!groups.has(element)) groups.set(element, []);
            } else if (['INPUT', 'SELECT', 'TEXTAREA', 'BUTTON'].includes(element.tagName) && element.type !== 'hidden') {
                const form = element.form ?? null;
                if (!groups.has(form)) groups.set(form, []);
                const name = element.name ? ` field=${JSON.stringify(element.name)}` : '';
                const needed = element.required ? ' [required]' : '';
                groups.get(form).push(`  ${describe(element)} <${element.type}>${name}${needed}`);
            }
            return false;
        });
        return [...groups].flatMap(([form, controls]) => [
            form ? `form method=${form.method} action=${JSON.stringify(form.action)}` : 'outside forms',
            ...controls,
        ]);
    };

    /** Returns all elements that match a CSS selector, in shadow roots too. */
    const select = (selector, root = document, found = []) => {
        found.push(...root.querySelectorAll(selector));
        for (const element of root.querySelectorAll('*')) {
            if (element.shadowRoot) select(selector, element.shadowRoot, found);
        }
        return found;
    };

    /** Returns the innermost elements that show a text, exact matches first. */
    const showing = (wanted) => {
        const needle = tidy(wanted, 1000).toLowerCase();
        const matches = [];
        walk(document, 0, (element) => {
            const shown = tidy(element.tagName === 'INPUT' ? nameOf(element) : contentText(element), 100000).toLowerCase();
            if (shown.includes(needle)) matches.push([element, shown]);
            return false;
        });
        const outer = new Set();
        for (const [element] of matches) {
            for (let up = element.parentNode ?? element.host; up; up = up.parentNode ?? up.host) outer.add(up);
        }
        let inner = matches.filter(([element]) => !outer.has(element));
        const exact = inner.filter(([, shown]) => shown === needle);
        if (exact.length) inner = exact;
        const used = inner.map(([element]) => {
            for (let up = element; up?.nodeType === 1; up = up.parentNode ?? up.host) {
                if (isActive(up, roleOf(up))) return up;
            }
            return element;
        });
        return [...new Set(used)];
    };

    /** Returns the elements a locator of ref, selector, role, name and text picks. */
    const locate = ({ ref, selector, role, name, text }) => {
        if (ref !== undefined) return [node(ref)];
        let found = selector !== undefined ? select(selector) : null;
        if (text !== undefined) {
            const shown = showing(text);
            found = found ? found.filter((own) => shown.includes(own)) : shown;
        }
        if (role !== undefined || name !== undefined) {
            if (!found) {
                found = [];
                walk(document, 0, (element) => {
                    found.push(element);
                    return false;
                });
            }
            found = found.filter((own) => {
                const has = roleOf(own);
                if (role !== undefined && has !== role) return false;
                if (name === undefined) return true;
                return (role !== undefined || isActive(own, has)) && nameOf(own, has) === tidy(name);
            });
        }
        return found ?? [];
    };

    /**
     * Returns a locator of an element that works in another visit: a CSS path,
     * or role and name inside a shadow root.
     */
    const path = (element) => {
        if (element.getRootNode() !== document) {
            return { role: roleOf(element), name: nameOf(element) };
        }
        let selector = '';
        for (let at = element; at?.nodeType === 1; at = at.parentElement) {
            const isSure = /^[\w-]{1,128}$/.test(at.id);
            const place = at.parentElement ? [...at.parentElement.children].indexOf(at) + 1 : 0;
            const piece = isSure ? `[id="${at.id}"]`
                : at.localName + (place ? `:nth-child(${place})` : '');
            selector = selector ? `${piece} > ${selector}` : piece;
            if (isSure) break;
        }
        return { selector };
    };

    /** Brings an element into view and reports whether it can be clicked. */
    const aim = (element) => {
        if (element.disabled) return 'disabled';
        const inside = () => {
            const box = [...element.getClientRects()].find((own) => own.width > 0 && own.height > 0);
            if (!box) return null;
            const [left, top] = [Math.max(box.left, 0), Math.max(box.top, 0)];
            const [right, bottom] = [Math.min(box.right, innerWidth), Math.min(box.bottom, innerHeight)];
            return right > left && bottom > top ? [(left + right) / 2, (top + bottom) / 2] : null;
        };
        if (!inside()) element.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
        const point = inside();
        if (!point || !isSeen(element)) return 'hidden';
        const hit = element.getRootNode().elementFromPoint(...point);
        const isHit = !hit || element.contains(hit) || hit.contains(element)
            || [...element.labels ?? []].some((label) => label.contains(hit));
        return isHit ? 'ok' : 'covered';
    };

    /** Tells the page that the value of a field changed. */
    const changed = (element) => {
        element.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
        element.dispatchEvent(new Event('change', { bubbles: true }));
    };

    /**
     * Replaces what a field holds.
     * @throws {Error} When it is no field that can be written.
     */
    const fill = (element, value) => {
        const isField = element.tagName === 'TEXTAREA' || element.tagName === 'INPUT'
            && !['checkbox', 'radio', 'file', 'button', 'submit', 'reset', 'image', 'hidden'].includes(element.type);
        if (!isField && !element.isContentEditable) throw new Error('This element is not a field to fill.');
        if (element.disabled || element.readOnly) throw new Error('The field is disabled or read-only.');
        element.focus();
        if (isField) {
            const kind = element.tagName === 'INPUT' ? HTMLInputElement : HTMLTextAreaElement;
            Object.getOwnPropertyDescriptor(kind.prototype, 'value').set.call(element, value);
        } else {
            element.textContent = value;
        }
        changed(element);
    };

    /**
     * Chooses an option of a list by its value.
     * @throws {Error} When there is none.
     */
    const choose = (element, value) => {
        const option = [...element.options ?? []].find((own) => own.value === value && !own.disabled);
        if (!option || element.disabled) throw new Error('No match: the list has no such option to choose.');
        if (!option.selected) {
            if (!element.multiple) element.selectedIndex = option.index;
            option.selected = true;
            changed(element);
        }
    };

    /**
     * Puts a file of base64 bytes into a file input.
     * @throws {Error} When the element is none or the data is no base64.
     */
    const upload = (element, filename, data) => {
        if (element.tagName !== 'INPUT' || element.type !== 'file') throw new Error('Pick a file input.');
        const bytes = Uint8Array.from(atob(data), (c) => c.charCodeAt(0));
        const files = new DataTransfer();
        files.items.add(new File([bytes], filename));
        element.files = files.files;
        changed(element);
    };

    /** Reports whether some shown text holds a text. */
    const holds = (text) => tidy(contentText(document.documentElement ?? document), 1e7)
        .toLowerCase().includes(tidy(text, 1000).toLowerCase());

    /** What each command does. */
    const OPS = {
        lines: ({ kind }) => ({ tree, elements, forms })[kind](),
        find: ({ pick }) => locate(pick).map((own) => ({ id: refOf(own), line: describe(own) })),
        holds: ({ text }) => holds(text),
        node: ({ id }) => node(id),
        aim: ({ id }) => aim(node(id)),
        path: ({ id }) => path(node(id)),
        focus: ({ id }) => node(id).focus(),
        state: ({ id }) => {
            const element = node(id);
            return { type: element.type ?? '', checked: element.checked ?? element.getAttribute('aria-checked') === 'true' };
        },
        fill: ({ id, value }) => fill(node(id), value),
        choose: ({ id, value }) => choose(node(id), value),
        upload: ({ id, filename, data }) => upload(node(id), filename, data),
        scroll: ({ x, y }) => scrollBy(x ?? 0, y ?? Math.round(innerHeight * 0.9)),
        ready: () => document.readyState,
    };

    globalThis.sensus = (command) => {
        next = Math.max(next, command.next);
        try {
            const value = OPS[command.op](command);
            return command.op === 'node' ? value : { value, next };
        } catch (error) {
            return { error: String(error.message ?? error), next };
        }
    };
})()
