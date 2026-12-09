// Only this module touches renderer-owned DOM. Payloads/events are JSON, never
// executable markup. Every callback is detached before its Rust closure drops.
const assets = new Map();
function loadAsset(url, css = false) {
  if (!url) return Promise.resolve();
  if (assets.has(url)) return assets.get(url);
  const promise = new Promise((resolve, reject) => {
    const el = document.createElement(css ? "link" : "script");
    if (css) { el.rel = "stylesheet"; el.href = url; }
    else { el.src = url; el.async = true; }
    el.onload = resolve;
    el.onerror = () => { el.remove(); assets.delete(url); reject(new Error(`Could not load ${css ? "styles" : "renderer"}. Please retry.`)); };
    document.head.append(el);
  });
  assets.set(url, promise);
  return promise;
}
function notify(handle, event) {
  if (handle.active && handle.callback) handle.callback(JSON.stringify(event));
}
function fail(handle, error) {
  if (!handle.active) return;
  handle.host.dataset.state = "error";
  notify(handle, { type: "error", message: error.message || String(error) });
}
function coordinate(point) {
  return point && Number.isFinite(point.latitude) && Number.isFinite(point.longitude)
    && Math.abs(point.latitude) <= 90 && Math.abs(point.longitude) <= 180;
}

export function createRenderer(id, kind, url, css, payload, callback) {
  const host = document.getElementById(id);
  // A route can unmount while scripts are loading. No late canvas or callback.
  if (!host?.isConnected) return null;
  const handle = { host, kind, callback, active: true, initialized:false, pending:JSON.parse(payload), chain: Promise.resolve(), fitRevision: null };
  handle.surface = document.createElement("div");
  handle.surface.className = "interop-surface";
  host.append(handle.surface);
  host.dataset.state = "loading";
  // Return ownership synchronously, before any asynchronous work. Unmount can
  // cancel loading even between JS construction and the WASM task resuming.
  void Promise.all([loadAsset(url), loadAsset(css, true)]).then(() => {
    if (!handle.active || !host.isConnected) return;
    if (kind === "map") createMap(handle, handle.pending);
    else createGraph(handle);
    handle.initialized = true;
    const initial = handle.pending;
    handle.pending = null;
    updateRenderer(handle,JSON.stringify(initial));
  }).catch(error => fail(handle,error));
  return handle;
}

function createMap(handle, data) {
  const L = window.L;
  const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;
  const options = data.options;
  const center = coordinate(options.center) ? options.center : { latitude: 20, longitude: 0 };
  const map = L.map(handle.surface, { center: [center.latitude, center.longitude], zoom: Number.isFinite(options.zoom) ? options.zoom : 2,
    minZoom: 2, maxZoom: 19, worldCopyJump: true, zoomAnimation: !reduced, fadeAnimation: !reduced, markerZoomAnimation: !reduced });
  Object.assign(handle, { map, layers: L.layerGroup().addTo(map), data, tileKey: undefined });
  const view = () => {
    if (!handle.active) return;
    clusterMarkers(handle);
    clearTimeout(handle.timer);
    handle.timer = setTimeout(() => {
      if (!handle.active) return;
      const bounds = map.getBounds();
      // The API's bounds are conventional longitudes; use the whole world if
      // the view spans the antimeridian (its SQL has no wrapped-box support).
      let west = bounds.getWest(), east = bounds.getEast();
      if (west < -180 || east > 180) { west = -180; east = 180; }
      notify(handle, { type: "view", north: Math.min(90,bounds.getNorth()), south: Math.max(-90,bounds.getSouth()), east, west, zoom: map.getZoom() });
    }, 250);
  };
  handle.view = view;
  map.on("moveend zoomend", view);
  map.on("click", event => {
    if (handle.data.options.editable) notify(handle, { type: "map_click", latitude: event.latlng.lat, longitude: event.latlng.wrap().lng });
  });
  handle.observer = new ResizeObserver(() => {
    if (handle.active) { map.invalidateSize({ pan: false }); view(); }
  });
  handle.observer.observe(handle.host);
  view();
}

function clusterMarkers(handle) {
  const L = window.L, { map, layers, data } = handle;
  layers.clearLayers();
  const groups = new Map();
  for (const loc of data.locations) {
    if (!coordinate(loc)) continue;
    const point = map.project([loc.latitude, loc.longitude]);
    const key = map.getZoom() >= 18 ? `point-${loc.id}` : `${Math.floor(point.x / 80)}-${Math.floor(point.y / 80)}`;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(loc);
  }
  handle.host.dataset.markerCount = String(groups.size);
  handle.host.dataset.locationCount = String(data.locations.length);
  for (const group of groups.values()) {
    const multiple = group.length > 1;
    const lat = group.reduce((sum,p) => sum + p.latitude,0) / group.length;
    const lng = group.reduce((sum,p) => sum + p.longitude,0) / group.length;
    const icon = L.divIcon({ className: multiple ? "omoide-map-cluster" : "omoide-map-marker", iconSize: [40,40], iconAnchor: [20,20],
      html: multiple ? `<span>${group.length}</span>` : "<span aria-hidden=\"true\">●</span>" });
    const marker = L.marker([lat,lng], { icon, title: multiple ? `${group.length} media items: zoom in` : `Media ${group[0].id}`, alt: "", keyboard: true }).addTo(layers);
    if (multiple) {
      marker.on("click", () => map.fitBounds(L.latLngBounds(group.map(p => [p.latitude,p.longitude])), { padding:[50,50], maxZoom:18, animate:false }));
    } else {
      const loc = group[0];
      const content = document.createElement("div");
      const image = document.createElement("img");
      image.src = loc.thumbnail; image.alt = `Media ${loc.id}`; image.width = 96; image.height = 96;
      const button = document.createElement("button");
      button.type = "button"; button.textContent = `View media ${loc.id}`;
      button.addEventListener("click", () => notify(handle, { type: "media_click", id: loc.id }));
      content.append(image, button);
      L.DomEvent.disableClickPropagation(content);
      marker.bindPopup(content);
    }
  }
}

function updateMap(handle, data) {
  const L = window.L, { map } = handle;
  const previous = handle.data.options;
  handle.data = data;
  const options = data.options;
  const tileKey = JSON.stringify([options.tile_url,options.tile_attribution]);
  if (handle.tileKey !== tileKey) {
    if (handle.tiles) map.removeLayer(handle.tiles);
    handle.tiles = null;
    handle.tileKey = tileKey;
    if (options.tile_url) {
      const attribution = document.createElement("span");
      attribution.textContent = options.tile_attribution;
      const text = options.tile_attribution === "© OpenStreetMap contributors"
        ? '<a href="https://www.openstreetmap.org/copyright">© OpenStreetMap</a> contributors' : attribution.innerHTML;
      handle.tiles = L.tileLayer(options.tile_url, { maxZoom:19, attribution:text }).addTo(map);
    }
  }
  if (coordinate(options.center) && (previous.center.latitude !== options.center.latitude || previous.center.longitude !== options.center.longitude || previous.zoom !== options.zoom)) {
    map.setView([options.center.latitude,options.center.longitude], options.zoom, { animate:false });
  }
  if (handle.selection) { map.removeLayer(handle.selection); handle.selection = null; }
  if (coordinate(options.selection)) {
    const icon = L.divIcon({ className: "omoide-map-selection", html: "<span aria-hidden=\"true\">◆</span>", iconSize:[40,40],iconAnchor:[20,20] });
    handle.selection = L.marker([options.selection.latitude,options.selection.longitude], { icon, draggable:options.editable, title: options.editable ? "Selected location: drag to adjust" : "Selected location" }).addTo(map);
    handle.selection.on("dragend", event => {
      const p = event.target.getLatLng().wrap();
      notify(handle, { type:"marker_drag", latitude:p.lat, longitude:p.lng });
    });
  }
  if (handle.fitRevision !== options.fit_revision && options.fit_revision > 0 && data.locations.length) {
    map.fitBounds(L.latLngBounds(data.locations.map(p => [p.latitude,p.longitude])), { padding:[50,50],maxZoom:18,animate:false });
  }
  handle.fitRevision = options.fit_revision;
  clusterMarkers(handle);
  handle.host.dataset.state = "ready";
  notify(handle, { type:"ready" });
}

function createGraph(handle) {
  const { Graph, NodeEvent, EdgeEvent } = window.G6;
  const graph = new Graph({ container:handle.surface, width:Math.max(1,handle.host.clientWidth), height:Math.max(1,handle.host.clientHeight),
    animation:false, padding:48, behaviors:["drag-element","drag-canvas","zoom-canvas"],
    node:{ type:"circle", state:{ highlight:{ opacity:1,lineWidth:4 }, inactive:{ opacity:0.25 } } },
    edge:{ type:"quadratic", state:{ highlight:{ opacity:1 },inactive:{ opacity:0.08 } } } });
  handle.graph = graph;
  const clear = () => {
    if (!handle.active) return;
    const states = {};
    for (const element of [...graph.getNodeData(),...graph.getEdgeData()]) states[element.id] = [];
    void graph.setElementState(states,false).catch(error => fail(handle,error));
  };
  const highlight = (id, node) => {
    const edges = graph.getEdgeData();
    const connected = node ? edges.filter(e => e.source === id || e.target === id) : edges.filter(e => e.id === id);
    const ids = new Set(connected.flatMap(e => [e.source,e.target]));
    if (node) ids.add(id);
    const edgeIds = new Set(connected.map(e => e.id));
    const states = {};
    for (const n of graph.getNodeData()) states[n.id] = [ids.has(n.id) ? "highlight" : "inactive"];
    for (const e of edges) states[e.id] = [edgeIds.has(e.id) ? "highlight" : "inactive"];
    void graph.setElementState(states,false).catch(error => fail(handle,error));
  };
  graph.on(NodeEvent.CLICK, event => {
    const id = Number(event.target?.id ?? event.data?.id);
    if (Number.isSafeInteger(id)) notify(handle,{ type:"person_click",id });
  });
  graph.on(NodeEvent.POINTER_ENTER, event => highlight(String(event.target?.id ?? event.data?.id),true));
  graph.on(EdgeEvent.POINTER_ENTER, event => highlight(String(event.target?.id ?? event.data?.id),false));
  graph.on(NodeEvent.POINTER_LEAVE,clear);
  graph.on(EdgeEvent.POINTER_LEAVE,clear);
  handle.observer = new ResizeObserver(() => {
    handle.chain = handle.chain.then(async () => {
      if (!handle.active) return;
      graph.setSize(Math.max(1,handle.host.clientWidth),Math.max(1,handle.host.clientHeight));
      if (graph.getNodeData().length) await graph.fitView(undefined,false);
    }).catch(error => fail(handle,error));
  });
  handle.observer.observe(handle.host);
}

async function updateGraph(handle, data) {
  if (!handle.active) return;
  const { graph, options } = data;
  const text = options.dark ? "#E8ECF3" : "#202C3D";
  const radius = Math.max(90,Math.min(260,options.spacing)) * Math.max(1,Math.sqrt(graph.nodes.length));
  const others = graph.nodes.filter(n => n.id !== graph.root_id);
  const nodes = graph.nodes.map(node => {
    const index = others.findIndex(n => n.id === node.id);
    const angle = Math.max(0,index) / Math.max(1,others.length) * 2 * Math.PI;
    const root = node.id === graph.root_id;
    const image = node.profile_thumbnail || undefined;
    return { id:String(node.id), data:{ name:node.name ?? `Person ${node.id}` }, style:{ x:root ? 0 : Math.cos(angle)*radius, y:root ? 0 : Math.sin(angle)*radius,
      size:root ? 56 : 44, fill:root ? "#465F9D" : "#637B9F", stroke:root ? "#FFFFFF" : "#6C9EFF", lineWidth:root ? 3.6 : 1.8,
      labelText:node.name ?? `Person ${node.id}`, labelFill:text,labelFontSize:12,labelPlacement:"bottom",labelOffsetY:6,labelWordWrap:true,labelMaxWidth:160,labelMaxLines:1,
      icon:Boolean(image),iconSrc:image,iconWidth:root ? 50 : 38,iconHeight:root ? 50 : 38,iconRadius:root ? 25 : 19,cursor:"pointer" } };
  });
  const weights = graph.edges.map(e => e.weight);
  const min = Math.min(...weights), max = Math.max(...weights);
  const edges = graph.edges.map((edge,index) => {
    const normalized = min === max ? 1 : (edge.weight-min)/(max-min);
    return { id:`edge-${index}`,source:String(edge.source),target:String(edge.target),data:{weight:edge.weight},
      style:{stroke:"#6C9EFF",lineWidth:0.9+Math.pow(normalized,0.55)*12+Math.log2(edge.weight+1)*1.1,opacity:0.25+normalized*0.7,
        labelText:options.show_edge_labels ? `${edge.weight} co-appearance${edge.weight===1?"":"s"}` : "",labelFill:text,labelFontSize:11,lineAppendWidth:12 } };
  });
  handle.graph.setData({ nodes,edges });
  await handle.graph.render();
  if (!handle.active) return;
  if (nodes.length) await handle.graph.fitView(undefined,false);
  if (!handle.active) return;
  Object.assign(handle.host.dataset, {state:"ready",nodeCount:String(nodes.length),edgeCount:String(edges.length)});
  notify(handle,{type:"ready"});
}

export function updateRenderer(handle, payload) {
  if (!handle?.active) return;
  try {
    const data = JSON.parse(payload);
    if (!handle.initialized) { handle.pending = data; return; }
    if (handle.kind === "map") updateMap(handle,data);
    else {
      // Coalesce rapid props while rendering; render()/fitView() never overlap.
      handle.pending = data;
      if (!handle.updating) {
        handle.updating = true;
        handle.chain = handle.chain.then(async () => {
          while (handle.active && handle.pending) {
            const next = handle.pending; handle.pending = null;
            await updateGraph(handle,next);
          }
        }).catch(error => fail(handle,error)).finally(() => {
          handle.updating = false;
          // A props update can arrive after the loop exits but before this
          // promise settles. Schedule that last payload too.
          if (handle.active && handle.pending) updateRenderer(handle,JSON.stringify(handle.pending));
        });
      }
    }
  } catch (error) { fail(handle,error); }
}

export function destroyRenderer(handle) {
  if (!handle?.active) return;
  handle.active = false;
  handle.callback = null;
  handle.pending = null;
  clearTimeout(handle.timer);
  handle.observer?.disconnect();
  if (handle.map) { handle.map.off(); handle.map.remove(); }
  // G6 render can be asynchronous. Wait for it before releasing its canvas.
  if (handle.graph) void handle.chain.finally(() => handle.graph.destroy()).catch(() => {});
  handle.surface?.remove();
  handle.host.dataset.state = "disposed";
}
