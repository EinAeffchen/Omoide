// Geometry only. Rust owns records, cards, selection and navigation.
export function createGridWindow(id, count, restore, callback) {
    const host = document.getElementById(id);
    const state = {host, count, callback, frame:0, restoreFrame:0, dead:false, last:''};
    const refresh = () => {
        state.frame = 0;
        if (state.dead || !host?.isConnected) return;
        const grid = host.querySelector('.media-grid');
        const card = grid?.querySelector('.media-card');
        if (!card) return;
        const style = getComputedStyle(grid);
        const columns = style.gridTemplateColumns.split(' ').length;
        const gap = parseFloat(style.rowGap) || 0;
        const pitch = card.getBoundingClientRect().height + gap;
        if (!(pitch > 0)) return;
        const totalRows = Math.ceil(state.count / columns);
        const top = host.getBoundingClientRect().top;
        const firstRow = Math.min(Math.max(0, totalRows - 1), Math.max(0, Math.floor(-top / pitch) - 2));
        const lastRow = Math.min(totalRows, Math.max(firstRow + 1, Math.ceil((innerHeight - top) / pitch) + 2));
        const start = firstRow * columns, end = Math.min(state.count, lastRow * columns);
        const before = firstRow * pitch, after = (totalRows - lastRow) * pitch;
        const key = [start, end, before, after].join(':');
        if (key !== state.last) { state.last = key; state.callback(start, end, before, after); }
    };
    state.schedule = () => { if (!state.dead && !state.frame) state.frame = requestAnimationFrame(refresh); };
    state.observer = new ResizeObserver(state.schedule);
    state.observer.observe(host);
    addEventListener('scroll', state.schedule, {passive:true});
    addEventListener('resize', state.schedule, {passive:true});
    state.schedule();
    if (restore > 0) {
        state.restoreFrame = requestAnimationFrame(() => {
            state.restoreFrame = requestAnimationFrame(() => {
                if (!state.dead) { scrollTo(0, restore); state.schedule(); }
            });
        });
    }
    return state;
}
export function updateGridWindow(state, count) { state.count = count; state.schedule(); }
export function destroyGridWindow(state) {
    state.dead = true;
    cancelAnimationFrame(state.frame); cancelAnimationFrame(state.restoreFrame);
    state.observer.disconnect();
    removeEventListener('scroll', state.schedule); removeEventListener('resize', state.schedule);
    state.callback = null;
}
