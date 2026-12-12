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
  if (options.fit_bounds && JSON.stringify(options.fit_bounds) !== JSON.stringify(previous.fit_bounds)) {
    const b=options.fit_bounds;
    map.fitBounds([[b.south,b.west],[b.north,b.east]],{padding:[50,50],maxZoom:18,animate:false});
  }
  if (handle.selection) { map.removeLayer(handle.selection); handle.selection = null; }
  if (coordinate(options.selection)) {
    // A conventional pin whose tip is the coordinate (U7), not a centred dot.
    const icon = L.divIcon({ className: "omoide-map-selection omoide-map-pin",
      html: "<svg viewBox=\"0 0 32 44\" width=\"32\" height=\"44\" aria-hidden=\"true\"><path d=\"M16 43C16 43 3 27.5 3 16a13 13 0 0 1 26 0c0 11.5-13 27-13 27Z\"/><circle cx=\"16\" cy=\"16\" r=\"5\"/></svg>",
      iconSize:[32,44], iconAnchor:[16,43] });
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
    zoomRange:[0.05,4],
    node:{ type:"circle", state:{ highlight:{ opacity:1,lineWidth:4,labelOpacity:1 }, inactive:{ opacity:0.2,labelOpacity:0.12 } } },
    edge:{ type:"line", state:{ highlight:{ opacity:0.9,labelOpacity:1 },inactive:{ opacity:0.04,labelOpacity:0 } } } });
  handle.graph = graph;
  const clear = () => {
    if (!handle.active) return;
    if (handle.focusId) return highlight(handle.focusId,true);
    const states = {};
    for (const element of [...graph.getNodeData(),...graph.getEdgeData()]) states[element.id] = [];
    return graph.setElementState(states,false).catch(error => fail(handle,error));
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
    return graph.setElementState(states,false).catch(error => fail(handle,error));
  };
  handle.highlight = highlight;
  handle.clearHighlight = clear;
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
      // Preserve the user's zoom and pan when surrounding controls resize.
    }).catch(error => fail(handle,error));
  });
  handle.observer.observe(handle.host);
}

async function updateGraph(handle, data) {
  if (!handle.active) return;
  const { graph, options } = data;
  const geometryKey = JSON.stringify([graph,options.spacing,options.weighted_layout]);
  const styleKey = JSON.stringify([geometryKey,options.dark,options.show_edge_labels]);
  const geometryChanged = geometryKey !== handle.geometryKey;
  handle.focusId = options.focus_id == null ? null : String(options.focus_id);
  if (styleKey !== handle.styleKey) {
  const text = options.dark ? "#f5f0e7" : "#29251f";
  const paper = options.dark ? "#211e1b" : "#f5f0e7";
  const radius = Math.max(90,Math.min(260,options.spacing)) * Math.max(1,Math.sqrt(graph.nodes.length));
  const others = graph.nodes.filter(n => n.id !== graph.root_id);
  const nodes = graph.nodes.map(node => {
    const index = others.findIndex(n => n.id === node.id);
    const angle = Math.max(0,index) / Math.max(1,others.length) * 2 * Math.PI;
    const root = node.id === graph.root_id;
    const image = node.profile_thumbnail || undefined;
    return { id:String(node.id), data:{ name:node.name ?? `Person ${node.id}` }, style:{ x:root ? 0 : Math.cos(angle)*radius, y:root ? 0 : Math.sin(angle)*radius,
      size:root ? 56 : 44, fill:paper, stroke:root ? "#c06b49" : "#9a8c7c", lineWidth:root ? 3.6 : 1.8,
      labelText:node.name ?? `Person ${node.id}`, labelFill:text,labelFontSize:14,labelPlacement:"bottom",labelOffsetY:8,labelWordWrap:true,labelMaxWidth:140,labelMaxLines:2,
      labelBackground:true,labelBackgroundFill:paper,labelBackgroundRadius:4,labelPadding:[3,5],labelOpacity:graph.nodes.length <= 40 || root ? 1 : 0,
      icon:Boolean(image),iconSrc:image,iconWidth:root ? 50 : 38,iconHeight:root ? 50 : 38,iconRadius:root ? 25 : 19,cursor:"pointer" } };
  });
  const weights = graph.edges.map(e => e.weight);
  const min = Math.min(...weights), max = Math.max(...weights);
  const edges = graph.edges.map((edge,index) => {
    const normalized = min === max ? 1 : (edge.weight-min)/(max-min);
    return { id:`edge-${index}`,source:String(edge.source),target:String(edge.target),data:{weight:edge.weight},
      style:{stroke:options.dark ? "#b7a18c" : "#86705d",lineWidth:1+Math.sqrt(normalized)*3,opacity:0.15+normalized*0.3,
        labelText:options.show_edge_labels ? String(edge.weight) : "",labelFill:text,labelFontSize:12,
        labelBackground:true,labelBackgroundFill:paper,labelPadding:[2,4],lineAppendWidth:12 } };
  });
  const edgeStyles = new Map(edges.map(edge => [edge.id,{...edge.style}]));
  let rendered = {nodes,edges};
  if (options.weighted_layout && geometryChanged) rendered = referenceRelationshipLayout(graph,nodes,edges,options);
  if (!geometryChanged) {
    // Display toggles preserve dragged node positions and the current viewport.
    const previousNodes = new Map(handle.graph.getNodeData().map(node => [node.id,node]));
    for (const node of rendered.nodes) {
      const position = handle.graph.getElementPosition(node.id);
      node.style.x = position[0]; node.style.y = position[1];
      const previous = previousNodes.get(node.id);
      if (previous) {
        node.clusterColor = previous.clusterColor;
        for (const key of ['size','iconWidth','iconHeight','iconRadius']) node.style[key] = previous.style[key];
      }
    }
  }
  // Retain community detection and weighted geometry with quieter styling.
  for (const node of rendered.nodes) {
    Object.assign(node.style,{fill:paper,shadowBlur:0,stroke:node.id === String(graph.root_id) ? "#c06b49" : node.clusterColor || "#9a8c7c",labelText:node.data.name,labelMaxLines:2});
  }
  for (const edge of rendered.edges) {
    Object.assign(edge.style,edgeStyles.get(edge.id),{shadowBlur:0,lineDash:undefined});
  }
  handle.graph.setData(rendered);
  await handle.graph.render();
  if (!handle.active) return;
  handle.geometryKey = geometryKey;
  handle.styleKey = styleKey;
  Object.assign(handle.host.dataset, {nodeCount:String(nodes.length),edgeCount:String(edges.length),labelMode:nodes.length > 40 ? "on-highlight" : "all"});
  }
  if ((geometryChanged || options.fit_revision !== handle.fitRevision) && graph.nodes.length) {
    await handle.graph.fitView(undefined,false);
    if (handle.graph.getZoom() > 1.2) await handle.graph.zoomTo(1.2,false);
  }
  if (handle.zoomRevision != null && options.zoom_revision !== handle.zoomRevision) {
    await handle.graph.zoomBy(Math.pow(1.25, options.zoom_revision-handle.zoomRevision),false);
  }
  if (handle.focusId && handle.focusId !== handle.previousFocusId) {
    await handle.graph.zoomTo(Math.max(0.85,handle.graph.getZoom()),false);
    await handle.graph.focusElement(handle.focusId,false);
  }
  handle.previousFocusId = handle.focusId;
  handle.fitRevision = options.fit_revision;
  handle.zoomRevision = options.zoom_revision;
  await handle.clearHighlight();
  if (!handle.active) return;
  Object.assign(handle.host.dataset, {state:"ready",zoom:String(handle.graph.getZoom()),focusId:handle.focusId || ""});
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

// Pure clustering and spring-layout functions ported unchanged from
// frontend/src/components/PersonRelationshipGraph.tsx (TypeScript types erased).
// Dioxus owns filters, requests, caps and lifecycle; G6 owns geometry/rendering.
const alpha=(hex,opacity)=>{const c=hexToRgb(hex);return `rgba(${c.r}, ${c.g}, ${c.b}, ${opacity})`;};
const CLUSTER_COLORS = [
  "#5B8FF9",
  "#61DDAA",
  "#65789B",
  "#F6BD16",
  "#7262FD",
  "#78D3F8",
  "#9661BC",
  "#F6903D",
  "#008685",
  "#F08BB4"
];
const MIN_SPACING = 90;
const MAX_SPACING = 260;
const DENSE_NODE_THRESHOLD = 160;
const DENSE_EDGE_THRESHOLD = 240;
const HIGH_LAYOUT_NODE_THRESHOLD = 180;
const clampForceSpacing = (value) => Math.max(MIN_SPACING, Math.min(MAX_SPACING, value));
const normalizeWeight = (weight, summary) => {
  if (summary.max === summary.min) {
    return 1;
  }
  return (weight - summary.min) / (summary.max - summary.min);
};
const rgbToHex = (r, g, b) => {
  const toHex = (value) => {
    const clamped = Math.max(0, Math.min(255, Math.round(value)));
    return clamped.toString(16).padStart(2, "0");
  };
  return `#${toHex(r)}${toHex(g)}${toHex(b)}`;
};
const hexToRgb = (hex) => {
  const sanitized = hex.replace("#", "");
  if (sanitized.length !== 6) {
    return { r: 0, g: 0, b: 0 };
  }
  return {
    r: parseInt(sanitized.slice(0, 2), 16),
    g: parseInt(sanitized.slice(2, 4), 16),
    b: parseInt(sanitized.slice(4, 6), 16)
  };
};
const interpolateHexColor = (from, to, amount) => {
  const clamped = Math.max(0, Math.min(1, amount));
  const start = hexToRgb(from);
  const end = hexToRgb(to);
  const r = start.r + (end.r - start.r) * clamped;
  const g = start.g + (end.g - start.g) * clamped;
  const b = start.b + (end.b - start.b) * clamped;
  return rgbToHex(r, g, b);
};
const clampSliderValue = (value) => Array.isArray(value) ? value[0] : value;
const pseudoRandom = (seed) => {
  const x = Math.sin(seed * 12.9898) * 43758.5453;
  return x - Math.floor(x);
};
const applyWeightedSpringLayout = (clustered, baseSpacing) => {
  const spacing = clampForceSpacing(baseSpacing);
  const nodes = clustered.nodes.map((node) => ({
    ...node,
    style: { ...node.style ?? {} }
  }));
  const edges = clustered.edges.map((edge) => ({
    ...edge,
    style: { ...edge.style ?? {} }
  }));
  const nodeCount = nodes.length;
  if (nodeCount === 0) {
    return { nodes, edges };
  }
  const initialRadius = spacing * Math.max(1.4, Math.sqrt(nodeCount) * 0.55);
  nodes.forEach((node, index) => {
    const angle = index / nodeCount * Math.PI * 2;
    node.style.x = Math.cos(angle) * initialRadius;
    node.style.y = Math.sin(angle) * initialRadius;
  });
  const radii = nodes.map((node) => {
    const styleSize = node.style?.size;
    const numericSize = typeof styleSize === "number" ? styleSize : node.size ?? 40;
    return Math.max(16, numericSize / 2);
  });
  const indexMap = /* @__PURE__ */ new Map();
  nodes.forEach((node, index) => {
    indexMap.set(node.id, index);
  });
  const sqrtCount = Math.sqrt(nodeCount);
  const areaEdge = spacing * Math.max(2.2, sqrtCount * 0.9);
  const idealArea = Math.pow(areaEdge, 2);
  const k = Math.sqrt(idealArea / nodeCount);
  const highDensityLayout = nodeCount >= HIGH_LAYOUT_NODE_THRESHOLD;
  let temperature = spacing * Math.max(
    highDensityLayout ? 2.1 : 2.6,
    sqrtCount * (highDensityLayout ? 1.18 : 1.6)
  );
  const iterations = highDensityLayout ? Math.min(120, Math.max(48, Math.round(nodeCount * 2.4))) : Math.min(160, Math.max(60, Math.round(nodeCount * 4)));
  const coolingFactor = highDensityLayout ? 0.88 : 0.92;
  const displacements = nodes.map(() => ({ x: 0, y: 0 }));
  for (let iteration = 0; iteration < iterations; iteration += 1) {
    displacements.forEach((disp) => {
      disp.x = 0;
      disp.y = 0;
    });
    for (let i = 0; i < nodeCount; i += 1) {
      for (let j = i + 1; j < nodeCount; j += 1) {
        let dx = (nodes[i].style.x ?? 0) - (nodes[j].style.x ?? 0);
        let dy = (nodes[i].style.y ?? 0) - (nodes[j].style.y ?? 0);
        let distSq = dx * dx + dy * dy;
        if (distSq < 1e-6) {
          const jitter = 0.01;
          const seed = iteration * nodeCount * 13 + i * 7 + j * 17;
          dx = (pseudoRandom(seed) - 0.5) * jitter;
          dy = (pseudoRandom(seed + 1) - 0.5) * jitter;
          distSq = dx * dx + dy * dy;
        }
        const dist = Math.sqrt(distSq);
        const minSep = radii[i] + radii[j] + spacing * 0.18;
        const repulsiveStrength = highDensityLayout ? 0.62 : 0.75;
        let repulsive = k * k / dist * repulsiveStrength;
        if (dist < minSep) {
          const overlapPush = highDensityLayout ? 1.2 : 1.6;
          repulsive += (minSep - dist) / minSep * k * overlapPush;
        }
        const fx = dx / dist * repulsive;
        const fy = dy / dist * repulsive;
        displacements[i].x += fx;
        displacements[i].y += fy;
        displacements[j].x -= fx;
        displacements[j].y -= fy;
      }
    }
    edges.forEach((edge, edgeIndex) => {
      const sourceIndex = indexMap.get(edge.source);
      const targetIndex = indexMap.get(edge.target);
      if (sourceIndex === void 0 || targetIndex === void 0) {
        return;
      }
      let dx = (nodes[sourceIndex].style.x ?? 0) - (nodes[targetIndex].style.x ?? 0);
      let dy = (nodes[sourceIndex].style.y ?? 0) - (nodes[targetIndex].style.y ?? 0);
      let distSq = dx * dx + dy * dy;
      if (distSq < 1e-6) {
        const jitter = 0.05;
        const offset = edgeIndex * 0.37;
        dx = Math.cos(offset) * jitter;
        dy = Math.sin(offset) * jitter;
        distSq = dx * dx + dy * dy;
      }
      const dist = Math.sqrt(distSq);
      const weight = Math.max(
        0,
        Math.min(1, edge.layoutWeight ?? edge.normalizedWeight ?? 0)
      );
      const desired = radii[sourceIndex] + radii[targetIndex] + spacing * (0.18 + (1 - weight) * 1.1);
      const diff = dist - desired;
      const adjustedStrength = 0.28 + weight * (highDensityLayout ? 0.85 : 1.1);
      const force = diff / (desired + 1e-6) * (k * adjustedStrength);
      const fx = dx / dist * force;
      const fy = dy / dist * force;
      displacements[sourceIndex].x -= fx;
      displacements[sourceIndex].y -= fy;
      displacements[targetIndex].x += fx;
      displacements[targetIndex].y += fy;
    });
    for (let i = 0; i < nodeCount; i += 1) {
      const disp = displacements[i];
      const dispLength = Math.hypot(disp.x, disp.y);
      if (dispLength < 1e-6) {
        continue;
      }
      const limited = Math.min(dispLength, temperature);
      nodes[i].style.x = (nodes[i].style.x ?? 0) + disp.x / dispLength * limited;
      nodes[i].style.y = (nodes[i].style.y ?? 0) + disp.y / dispLength * limited;
    }
    temperature *= coolingFactor;
  }
  const averageX = nodes.reduce((sum, node) => sum + (node.style.x ?? 0), 0) / nodeCount;
  const averageY = nodes.reduce((sum, node) => sum + (node.style.y ?? 0), 0) / nodeCount;
  let maxDistance = 0;
  nodes.forEach((node) => {
    const normalizedX = (node.style.x ?? 0) - averageX;
    const normalizedY = (node.style.y ?? 0) - averageY;
    const distance = Math.hypot(normalizedX, normalizedY);
    maxDistance = Math.max(maxDistance, distance);
    node.style = {
      ...node.style,
      x: normalizedX,
      y: normalizedY
    };
    node.x = normalizedX;
    node.y = normalizedY;
  });
  const maxAllowedRadius = spacing * Math.max(2.8, Math.sqrt(nodeCount) * 1.3);
  if (maxDistance > maxAllowedRadius && maxDistance > 0) {
    const scale = maxAllowedRadius / maxDistance;
    nodes.forEach((node) => {
      node.style = {
        ...node.style,
        x: (node.style.x ?? 0) * scale,
        y: (node.style.y ?? 0) * scale
      };
      node.x = (node.x ?? 0) * scale;
      node.y = (node.y ?? 0) * scale;
    });
  }
  return { nodes, edges };
};
const sharedNeighborCount = (nodeIdA, nodeIdB, adjacencySets, depthLookup) => {
  const neighborsA = adjacencySets.get(nodeIdA);
  const neighborsB = adjacencySets.get(nodeIdB);
  if (!neighborsA || !neighborsB || neighborsA.size === 0 || neighborsB.size === 0) {
    return 0;
  }
  const smaller = neighborsA.size < neighborsB.size ? neighborsA : neighborsB;
  const larger = smaller === neighborsA ? neighborsB : neighborsA;
  let count = 0;
  smaller.forEach((neighbor) => {
    if (larger.has(neighbor) && (depthLookup.get(neighbor) ?? 1) > 0) {
      count += 1;
    }
  });
  return count;
};
const applyClustering = (data) => {
  const nodes = (data.nodes ?? []).map(
    (node) => ({
      ...node,
      style: { ...node.style ?? {} }
    })
  );
  const edges = (data.edges ?? []).map(
    (edge) => ({
      ...edge,
      style: { ...edge.style ?? {} }
    })
  );
  const denseGraph = nodes.length >= DENSE_NODE_THRESHOLD || edges.length >= DENSE_EDGE_THRESHOLD;
  if (!nodes.length) {
    return { nodes, edges, clusters: [] };
  }
  const nodeLookup = /* @__PURE__ */ new Map();
  const depthLookup = /* @__PURE__ */ new Map();
  nodes.forEach((node) => {
    nodeLookup.set(node.id, node);
    depthLookup.set(node.id, node.depth ?? 1);
  });
  const adjacency = /* @__PURE__ */ new Map();
  const adjacencySets = /* @__PURE__ */ new Map();
  const adjacencyNormalized = /* @__PURE__ */ new Map();
  const nodeMetrics = /* @__PURE__ */ new Map();
  const ensureMetrics = (nodeId) => {
    let metrics = nodeMetrics.get(nodeId);
    if (!metrics) {
      metrics = { degree: 0, totalNormalized: 0, maxNormalized: 0 };
      nodeMetrics.set(nodeId, metrics);
    }
    return metrics;
  };
  const updateMetrics = (nodeId, neighborId, normalized) => {
    const metrics = ensureMetrics(nodeId);
    metrics.degree += 1;
    metrics.totalNormalized += normalized;
    if (normalized >= metrics.maxNormalized) {
      metrics.maxNormalized = normalized;
      metrics.strongestNeighbor = neighborId;
    }
  };
  nodes.forEach((node) => {
    adjacency.set(node.id, /* @__PURE__ */ new Map());
    adjacencySets.set(node.id, /* @__PURE__ */ new Set());
    adjacencyNormalized.set(node.id, /* @__PURE__ */ new Map());
  });
  edges.forEach((edge) => {
    const weight = edge.weight ?? 1;
    const normalized = Math.max(
      0,
      Math.min(1, edge.layoutWeight ?? edge.normalizedWeight ?? 0)
    );
    adjacency.get(edge.source)?.set(edge.target, weight);
    adjacency.get(edge.target)?.set(edge.source, weight);
    adjacencySets.get(edge.source)?.add(edge.target);
    adjacencySets.get(edge.target)?.add(edge.source);
    adjacencyNormalized.get(edge.source)?.set(edge.target, normalized);
    adjacencyNormalized.get(edge.target)?.set(edge.source, normalized);
    updateMetrics(edge.source, edge.target, normalized);
    updateMetrics(edge.target, edge.source, normalized);
  });
  const labels = /* @__PURE__ */ new Map();
  nodes.forEach((node) => {
    labels.set(node.id, node.id);
  });
  const rootIds = nodes.filter((node) => node.depth === 0).map((node) => node.id);
  const rootSet = new Set(rootIds);
  const iterations = Math.max(
    4,
    Math.min(12, Math.ceil(Math.sqrt(nodes.length)))
  );
  for (let iteration = 0; iteration < iterations; iteration += 1) {
    const clusterCounts = /* @__PURE__ */ new Map();
    labels.forEach((label) => {
      clusterCounts.set(label, (clusterCounts.get(label) ?? 0) + 1);
    });
    let changed = false;
    nodes.forEach((node) => {
      const neighbors = adjacency.get(node.id);
      if (!neighbors || !neighbors.size) {
        return;
      }
      const currentLabel = labels.get(node.id) ?? node.id;
      let bestLabel = currentLabel;
      let bestScore = -Infinity;
      neighbors.forEach((weight, neighborId) => {
        const neighborLabel = labels.get(neighborId) ?? neighborId;
        const neighborNode = nodeLookup.get(neighborId);
        if (!neighborNode) {
          return;
        }
        const normalized = adjacencyNormalized.get(node.id)?.get(neighborId) ?? 0;
        let influence = weight * (0.24 + Math.pow(Math.max(normalized, 0), 1.6) * 2.6);
        if (rootSet.has(node.id) || rootSet.has(neighborId)) {
          influence *= 0.25;
        }
        const neighborDegree = Math.max(
          1,
          adjacencySets.get(neighborId)?.size ?? 1
        );
        const degreeDamping = 1 / Math.log2(neighborDegree + 1.5);
        const shared = sharedNeighborCount(
          node.id,
          neighborId,
          adjacencySets,
          depthLookup
        );
        const similarityBoost = 1 + shared * 0.55;
        const compositeScore = influence * similarityBoost * degreeDamping;
        const neighborClusterSize = clusterCounts.get(neighborLabel) ?? 1;
        const bestClusterSize = clusterCounts.get(bestLabel) ?? 1;
        if (compositeScore > bestScore || Math.abs(compositeScore - bestScore) < 1e-6 && neighborClusterSize > bestClusterSize || Math.abs(compositeScore - bestScore) < 1e-6 && neighborClusterSize === bestClusterSize && neighborLabel < bestLabel) {
          bestScore = compositeScore;
          bestLabel = neighborLabel;
        }
      });
      if (bestLabel !== currentLabel) {
        labels.set(node.id, bestLabel);
        changed = true;
      }
    });
    if (!changed) {
      break;
    }
  }
  nodes.forEach((node) => {
    if (rootSet.has(node.id)) {
      return;
    }
    const metrics = nodeMetrics.get(node.id);
    if (!metrics) {
      return;
    }
    if (metrics.degree <= 1 && metrics.maxNormalized <= 0.22) {
      labels.set(node.id, node.id);
      return;
    }
    if (metrics.degree <= 2 && metrics.maxNormalized <= 0.18 && metrics.totalNormalized <= 0.38) {
      labels.set(node.id, node.id);
    }
  });
  const labelToCluster = /* @__PURE__ */ new Map();
  const labelCounts = /* @__PURE__ */ new Map();
  labels.forEach((label) => {
    labelCounts.set(label, (labelCounts.get(label) ?? 0) + 1);
  });
  const sortedLabels = Array.from(labelCounts.entries()).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0])).map(([label]) => label);
  sortedLabels.forEach((label, index) => {
    const clusterId = `cluster-${index}`;
    labelToCluster.set(label, {
      id: clusterId,
      color: CLUSTER_COLORS[index % CLUSTER_COLORS.length]
    });
  });
  const clusterSummaries = /* @__PURE__ */ new Map();
  const backgroundColor = "#0B1224";
  nodes.forEach((node) => {
    const label = labels.get(node.id);
    const cluster = label ? labelToCluster.get(label) : void 0;
    if (cluster) {
      node.cluster = cluster.id;
      node.clusterColor = cluster.color;
    }
    const summary = clusterSummaries.get(cluster?.id ?? node.id) ?? {
      id: cluster?.id ?? node.id,
      color: cluster?.color ?? alpha("#5B8FF9", 0.9),
      nodeIds: [],
      totalWeight: 0,
      hasRoot: false,
      bridgeCount: 0
    };
    summary.nodeIds.push(node.id);
    summary.totalWeight += node.totalWeight ?? 0;
    summary.hasRoot = summary.hasRoot || node.depth === 0;
    clusterSummaries.set(summary.id, summary);
  });
  const bridgingMap = /* @__PURE__ */ new Map();
  nodes.forEach((node) => {
    bridgingMap.set(node.id, /* @__PURE__ */ new Set());
  });
  edges.forEach((edge) => {
    const sourceNode = nodeLookup.get(edge.source);
    const targetNode = nodeLookup.get(edge.target);
    if (!sourceNode || !targetNode) {
      return;
    }
    const isInterCluster = sourceNode.cluster !== targetNode.cluster;
    const normalized = Math.max(
      0,
      Math.min(1, edge.normalizedWeight ?? 0)
    );
    edge.data = {
      ...edge.data,
      isInterCluster
    };
    const baseStroke = edge.style?.stroke ?? "#6C7A99";
    if (isInterCluster) {
      bridgingMap.get(edge.source)?.add(targetNode.cluster ?? "");
      bridgingMap.get(edge.target)?.add(sourceNode.cluster ?? "");
      const sourceSummary = sourceNode.cluster ? clusterSummaries.get(sourceNode.cluster) : void 0;
      const targetSummary = targetNode.cluster ? clusterSummaries.get(targetNode.cluster) : void 0;
      if (sourceSummary) {
        sourceSummary.bridgeCount += 1;
      }
      if (targetSummary) {
        targetSummary.bridgeCount += 1;
      }
      edge.style = {
        ...edge.style,
        stroke: interpolateHexColor(baseStroke, "#9FA6BF", 0.6),
        lineWidth: Math.min(
          8,
          Math.max(
            1.2,
            (edge.visualWidth ?? 2) * (0.45 + normalized * 0.4)
          )
        ),
        opacity: Math.min(0.38, 0.12 + normalized * 0.32),
        lineDash: [4, 9],
        shadowColor: void 0,
        shadowBlur: 0,
        lineCap: "round",
        lineJoin: "round",
        cursor: "pointer"
      };
    } else {
      const clusterColor = sourceNode.clusterColor && sourceNode.clusterColor === targetNode.clusterColor ? sourceNode.clusterColor : sourceNode.clusterColor ?? targetNode.clusterColor;
      const strokeColor = clusterColor ? interpolateHexColor(
        baseStroke,
        clusterColor,
        Math.min(0.8, 0.35 + normalized * 0.45)
      ) : baseStroke;
      edge.style = {
        ...edge.style,
        stroke: strokeColor,
        lineWidth: denseGraph ? Math.max(1.8, (edge.visualWidth ?? 2.2) * 0.8) : Math.max(2.2, edge.visualWidth ?? 2.2),
        opacity: denseGraph ? Math.max(0.18, Math.min(0.6, 0.12 + normalized * 0.4)) : Math.max(edge.intensity ?? 0.08, 0.08 + normalized * 0.32),
        shadowColor: denseGraph ? alpha(strokeColor, Math.min(0.35, 0.18 + normalized * 0.28)) : alpha(strokeColor, 0.3 + normalized * 0.45),
        shadowBlur: denseGraph ? edge.style?.shadowBlur ?? 0 : Math.max(edge.style?.shadowBlur ?? 0, 12 + normalized * 8),
        lineDash: void 0,
        lineCap: "round",
        lineJoin: "round",
        cursor: "pointer"
      };
    }
  });
  nodes.forEach((node) => {
    node.bridgeScore = bridgingMap.get(node.id)?.size ?? 0;
    const clusterColor = node.clusterColor;
    if (clusterColor) {
      const fill = interpolateHexColor(
        backgroundColor,
        clusterColor,
        node.isRoot ? 0.6 : 0.45
      );
      const stroke = interpolateHexColor(backgroundColor, clusterColor, 0.92);
      const shadow = alpha(
        clusterColor,
        denseGraph ? node.isRoot ? 0.45 : 0.35 : node.isRoot ? 0.6 : 0.45
      );
      const clusterShadowBlur = denseGraph ? node.isRoot ? 14 : 8 : node.isRoot ? 26 : 16;
      node.style = {
        ...node.style,
        fill,
        stroke,
        lineWidth: Math.max(Number(node.style?.lineWidth ?? 2), node.isRoot ? 3.6 : 2.4),
        shadowColor: shadow,
        shadowBlur: clusterShadowBlur
      };
    }
    if (node.isRoot) {
      const rootShadowBlur = denseGraph ? 18 : 28;
      node.style = {
        ...node.style,
        stroke: "#FFFFFF",
        lineWidth: Math.max(Number(node.style?.lineWidth ?? 0), 4),
        shadowColor: alpha("#FFFFFF", denseGraph ? 0.4 : 0.5),
        shadowBlur: rootShadowBlur
      };
    }
  });
  const clusters = Array.from(clusterSummaries.values()).sort((a, b) => {
    if (a.hasRoot && !b.hasRoot) return -1;
    if (!a.hasRoot && b.hasRoot) return 1;
    return b.totalWeight - a.totalWeight;
  });
  return { nodes, edges, clusters };
};

function referenceRelationshipLayout(graph,nodes,edges,options){
  const weights=graph.edges.map(e=>e.weight),summary={min:Math.min(...weights),max:Math.max(...weights)};
  const totals=new Map();graph.edges.forEach(e=>{totals.set(e.source,(totals.get(e.source)||0)+e.weight);totals.set(e.target,(totals.get(e.target)||0)+e.weight);});
  nodes.forEach((node,i)=>{const original=graph.nodes[i],totalWeight=totals.get(original.id)||0;const size=32+Math.min(28,Math.sqrt(totalWeight||1)*4.2)+(original.depth===0?12:0);Object.assign(node,{depth:original.depth,totalWeight,isRoot:original.id===graph.root_id,size});Object.assign(node.style,{size,iconWidth:size-6,iconHeight:size-6,iconRadius:(size-6)/2,labelText:`${node.data.name}\n${totalWeight} shared`,labelMaxLines:2});});
  edges.forEach((edge,i)=>{const weight=graph.edges[i].weight,normalized=normalizeWeight(weight,summary),layoutWeight=normalized>=0.5?Math.min(1,normalized*1.15):normalized>=0.3?normalized:Math.pow(normalized,1.8)*0.1;Object.assign(edge,{weight,normalizedWeight:normalized,layoutWeight,visualWidth:edge.style.lineWidth,intensity:0.04+Math.pow(normalized,1.25)*0.96});});
  const clustered=applyClustering({nodes,edges});
  return compactRelationshipLayout(applyWeightedSpringLayout(clustered,options.spacing),options.spacing);
}

// Weak spring edges can send nodes thousands of pixels away and fitView then
// shrinks every portrait to a dot. Normalize the extent, then separate portrait
// and label bounds without changing community membership or edge weights.
function compactRelationshipLayout(data, spacing) {
  const nodes = data.nodes;
  if (nodes.length < 2) return data;
  const xs = nodes.map(n=>n.style.x), ys = nodes.map(n=>n.style.y);
  const minX = Math.min(...xs), minY = Math.min(...ys);
  const span = Math.max(Math.max(...xs)-minX,Math.max(...ys)-minY,1);
  const extent = Math.sqrt(nodes.length) * spacing * 0.55;
  nodes.forEach(node=>{
    node.style.x = (node.style.x-minX)*extent/span;
    node.style.y = (node.style.y-minY)*extent/span;
  });
  const labels = nodes.length <= 40;
  for (let pass=0;pass<80;pass++) {
    let moved = false;
    for (let i=0;i<nodes.length;i++) for (let j=i+1;j<nodes.length;j++) {
      const a=nodes[i].style,b=nodes[j].style;
      const dx=b.x-a.x,dy=b.y-a.y;
      const width=labels ? 160 : (Number(a.size)+Number(b.size))/2+20;
      const height=(Number(a.size)+Number(b.size))/2+(labels ? 60 : 20);
      const overlapX=width-Math.abs(dx),overlapY=height-Math.abs(dy);
      if (overlapX<=0 || overlapY<=0) continue;
      moved=true;
      if (overlapX<overlapY) {
        const shift=(dx>=0?1:-1)*(overlapX+1)/2;
        a.x-=shift;b.x+=shift;
      } else {
        const shift=(dy>=0?1:-1)*(overlapY+1)/2;
        a.y-=shift;b.y+=shift;
      }
    }
    if (!moved) break;
  }
  return data;
}
