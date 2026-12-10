function runPreview(key, expectedUrl, request) {
    if (location.href !== expectedUrl) return null;

    const state = window[key] ??= {
        refs: new WeakMap(),
        nodes: new Map(),
        next: 0,
        marks: new Map(),
        pick: null,
        pickController: null,
        layer: null
    };
    const { action, ref, selector } = request;
    const controls = 'a[href],button,input:not([type=hidden]),select,textarea,summary,[role=button],[role=link],[role=tab],[role=checkbox],[contenteditable=true]';
    const clip = (value, size) => String(value ?? '').trim().replace(/\s+/g, ' ').slice(0, size);
    const label = node => clip(node.getAttribute('aria-label') || node.getAttribute('alt') ||
        node.innerText || node.getAttribute('placeholder') || node.title || node.name, 150);
    const selectorFor = node => {
        if (node.id) return '#' + CSS.escape(node.id);
        const parts = [];
        for (let el = node; el && el !== document.body && parts.length < 7; el = el.parentElement) {
            let index = 1;
            for (let prev = el.previousElementSibling; prev; prev = prev.previousElementSibling) {
                if (prev.localName === el.localName) index++;
            }
            parts.unshift(CSS.escape(el.localName) + ':nth-of-type(' + index + ')');
            if (el.parentElement === document.body) parts.unshift('body');
        }
        return parts.join(' > ');
    };
    const visible = node => node?.isConnected && node.getClientRects().length > 0 &&
        getComputedStyle(node).visibility === 'visible';
    const find = () => {
        if (ref) return state.nodes.get(ref)?.deref();
        try { return selector ? document.querySelector(selector) : null; }
        catch { return null; }
    };
    const inventory = () => {
        const elements = [];
        const count = Math.max(1, Math.min(request.max ?? 60, 150));
        for (const [name, target] of state.nodes) {
            if (!target.deref()?.isConnected) state.nodes.delete(name);
        }
        for (const node of document.querySelectorAll(controls)) {
            if (!visible(node)) continue;
            let name = state.refs.get(node);
            if (!name) {
                name = 'el-' + (++state.next);
                state.refs.set(node, name);
            }
            state.nodes.set(name, new WeakRef(node));
            elements.push({
                ref: name, role: node.getAttribute('role') || node.localName,
                label: label(node), selector: node.id ? selectorFor(node) : undefined,
                disabled: node.matches(':disabled, [aria-disabled=true]') || undefined
            });
            if (elements.length >= count) break;
        }
        return { success: true, elements, url: location.href, title: document.title.slice(0, 240) };
    };
    const draw = () => {
        for (const [id, mark] of state.marks) {
            if (!mark.node.region && !visible(mark.node)) {
                mark.box.remove();
                state.marks.delete(id);
                continue;
            }
            const r = mark.node.getBoundingClientRect();
            Object.assign(mark.box.style, {
                left: r.left + 'px', top: r.top + 'px',
                width: r.width + 'px', height: r.height + 'px'
            });
        }
    };
    const mark = (id, node, caption) => {
        if (!state.layer) {
            const host = document.createElement('div');
            host.style.cssText = 'position:fixed;inset:0;pointer-events:none;z-index:2147483647';
            state.layer = host.attachShadow({ mode: 'closed' });
            document.documentElement.append(host);
            window.addEventListener('scroll', draw, { capture: true, passive: true });
            window.addEventListener('resize', draw, { passive: true });
            const update = () => {
                draw();
                if (state.marks.size || state.pickController) requestAnimationFrame(update);
                else state.drawing = false;
            };
            state.update = update;
        }
        remove(id);
        const box = document.createElement('div');
        box.style.cssText = 'position:fixed;box-sizing:border-box;border:2px solid #5ed1b1;border-radius:4px;background:#43ba941f;pointer-events:none';
        const badge = document.createElement('span');
        badge.style.cssText = 'position:absolute;left:0;top:0;background:#163b34;color:#ebfff8;border-radius:3px;padding:2px 5px;font:12px system-ui;white-space:nowrap';
        badge.textContent = clip(caption, 60);
        if (badge.textContent) box.append(badge);
        state.layer.append(box);
        state.marks.set(id, { node, box });
        draw();
        if (!state.drawing) {
            state.drawing = true;
            requestAnimationFrame(state.update);
        }
    };
    const remove = id => {
        state.marks.get(id)?.box.remove();
        state.marks.delete(id);
    };
    const stopPicking = () => {
        state.pickController?.abort();
        state.pickController = null;
        remove('pointer');
    };

    if (action === 'read') {
        const text = document.body?.innerText ?? '';
        const start = Math.min(text.length, Math.max(0, request.start ?? 0));
        const end = Math.min(text.length, start + Math.min(24000, Math.max(1, request.count ?? 8000)));
        return { success: true, kind: 'url', url: location.href, title: document.title.slice(0, 240),
            start, end, total_chars: text.length, text: text.slice(start, end) };
    }
    if (action === 'elements') return inventory();
    if (action === 'begin-note') {
        stopPicking();
        state.pick = null;
        const controller = new AbortController();
        state.pickController = controller;
        const options = { capture: true, signal: controller.signal };
        window.addEventListener('pointermove', event => {
            if (event.isTrusted && event.target instanceof Element) mark('pointer', event.target, '');
        }, options);
        let start;
        const crop = (left, top, width, height) => {
            const x = Math.max(0, left);
            const y = Math.max(0, top);
            return {
                x: x + scrollX, y: y + scrollY,
                width: Math.min(left + width - x, innerWidth - x, 1200),
                height: Math.min(top + height - y, innerHeight - y, 900),
                scale: 1
            };
        };
        const finish = (node, selection) => {
            state.pick = selection;
            state.noteTarget = node;
            stopPicking();
            mark('draft', node, 'Note');
        };
        window.addEventListener('pointerdown', event => {
            if (!event.isTrusted || event.button !== 0) return;
            start = { x: event.clientX, y: event.clientY };
            event.preventDefault();
            event.stopImmediatePropagation();
        }, options);
        window.addEventListener('pointerup', event => {
            if (!event.isTrusted || event.button !== 0 || !start) return;
            event.stopImmediatePropagation();
            const width = Math.abs(start.x - event.clientX);
            const height = Math.abs(start.y - event.clientY);
            if (width < 10 || height < 10) return;
            const rect = crop(Math.min(start.x, event.clientX), Math.min(start.y, event.clientY), width, height);
            const region = {
                region: true,
                getBoundingClientRect: () => ({
                    left: rect.x - scrollX, top: rect.y - scrollY, width: rect.width, height: rect.height
                })
            };
            window.addEventListener('click', click => {
                click.preventDefault();
                click.stopImmediatePropagation();
            }, { capture: true, once: true, signal: AbortSignal.timeout(220) });
            finish(region, { selector: '', label: 'Selected region', clip: rect });
        }, options);
        window.addEventListener('click', event => {
            const node = event.target;
            if (!event.isTrusted || !(node instanceof Element)) return;
            event.preventDefault();
            event.stopImmediatePropagation();
            const rect = node.getBoundingClientRect();
            finish(node, { selector: selectorFor(node), label: label(node) || node.localName,
                clip: crop(rect.left, rect.top, rect.width, rect.height) });
        }, options);
        return { success: true };
    }
    if (action === 'poll-note') return state.pick;
    if (action === 'cancel-note') {
        stopPicking();
        remove('draft');
        state.pick = null;
        state.noteTarget = null;
        return { success: true };
    }
    if (action === 'save-note') {
        if (state.noteTarget?.isConnected || state.noteTarget?.region) {
            mark('user-' + request.number, state.noteTarget, String(request.number));
        }
        remove('draft');
        state.noteTarget = null;
        state.pick = null;
        return { success: true };
    }
    if (action === 'clear-notes' || (action === 'unpin' && !ref && !selector)) {
        const prefix = action === 'clear-notes' ? 'user-' : 'agent-';
        for (const id of state.marks.keys()) if (id.startsWith(prefix)) remove(id);
        return { success: true, acted: action };
    }
    if (action === 'hold' || action === 'strobe') {
        let count = 0;
        const ids = [];
        for (const node of document.querySelectorAll(controls)) {
            const rect = node.getBoundingClientRect();
            if (!visible(node) || rect.bottom < 0 || rect.top > innerHeight || rect.right < 0 || rect.left > innerWidth) continue;
            const id = 'agent-' + action + '-' + count++;
            mark(id, node, label(node));
            ids.push(id);
            if (count >= 40) break;
        }
        if (action === 'strobe') setTimeout(() => ids.forEach(remove), 1300);
        return { success: true, acted: action };
    }
    const node = find();
    if ((action !== 'scroll' || ref || selector) && !visible(node)) {
        return { success: false, error: 'This element is gone. Call elements again.' };
    }
    if (action === 'scroll') {
        const scrollable = node ?? window;
        if (request.to === 'top') scrollable.scrollTo({ top: 0 });
        else if (request.to === 'bottom') scrollable.scrollTo({ top: node?.scrollHeight ?? document.documentElement.scrollHeight });
        else if (node && node.scrollHeight <= node.clientHeight) node.scrollIntoView({ block: 'center' });
        else scrollable.scrollBy({ top: Math.max(-10000, Math.min(request.amount ?? innerHeight * 0.85, 10000)) });
    } else if (action === 'pin') {
        mark('agent-target-' + (ref || selector), node, request.text || label(node));
    } else if (action === 'unpin') {
        for (const [id, item] of state.marks) {
            if (id.startsWith('agent-') && item.node === node) remove(id);
        }
    } else {
        if (node.matches(':disabled, [aria-disabled=true], input[type=file]')) {
            return { success: false, error: 'This control cannot be used by Hermes.' };
        }
        node.scrollIntoView({ block: 'nearest', inline: 'nearest' });
        const r = node.getBoundingClientRect();
        if (action === 'hover' || action === 'click') {
            const x = Math.max(0, Math.min(innerWidth - 1, r.left + r.width / 2));
            const y = Math.max(0, Math.min(innerHeight - 1, r.top + r.height / 2));
            return { success: true, acted: action, point: { x, y } };
        }
        if (action === 'type') {
            const value = String(request.text ?? '').slice(0, 20000);
            if (node instanceof HTMLTextAreaElement || node instanceof HTMLInputElement &&
                /^(text|email|password|number|search|tel|url)$/i.test(node.type)) {
                const proto = node instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
                node.focus();
                Object.getOwnPropertyDescriptor(proto, 'value').set.call(node, value);
            } else if (node.isContentEditable) {
                node.focus();
                node.textContent = value;
            } else return { success: false, error: 'This element does not take text.' };
            node.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertText' }));
            node.dispatchEvent(new Event('change', { bubbles: true }));
            if (request.submit) node.form?.requestSubmit();
        } else if (action === 'press') {
            const pressed = clip(request.key, 24);
            if (!pressed || (node === document.body || node === document.documentElement) &&
                pressed.length === 1 && !request.allow_shortcut) {
                return { success: false, error: 'Choose a control for this key.' };
            }
            node.focus();
            return { success: true, acted: action, pressed };
        }
    }
    return { ...inventory(), acted: action };
}
