// SPDX-License-Identifier: MIT
import { el, button, copy, scope, viewRoot, bytes, basename } from "./ui.js";
import { mountPlacements } from "./placements_view.js";
import { guide, mountConfig } from "./config_view.js";
import { decodeImage } from "./binary.js";
export function mount(ctx, options = {}) {
  const root = viewRoot("archives"),
    life = scope(root),
    bar = el("div", "archive-bar"),
    crumbs = el("div", "breadcrumbs"),
    search = el("input"),
    pills = el("div", "filter-pills"),
    body = el("div", "archive-content pane-scroll");
  let chain = options.archiveChain || [],
    kind = options.filterKind || "all",
    sortBy = null,
    sortDir = "asc",
    seq = 0,
    timer,
    placementLife,
    configLife,
    documentOpen = false;
  search.placeholder = "Search archive by name, ext, or 0x hash (/)";
  search.setAttribute("aria-label", "Search archives");
  bar.append(crumbs, search, pills);
  const pillDefs = [
    ["all", "All"],
    ["archive", "Archives"],
    ["model", "Models"],
    ["texture", "Textures"],
    ["meta", "Meta/XML"],
    ["audio", "Audio"],
  ];
  const pillButtons = new Map();
  for (const [key, label] of pillDefs) {
    const b = button(label, () => {
      kind = key;
      pills
        .querySelectorAll("button")
        .forEach((n) => n.classList.toggle("active", n === b));
      life.ready = load();
    });
    b.classList.toggle("active", key === kind);
    pillButtons.set(key, { button: b, label });
    pills.append(b);
  }
  function updatePillCounts(counts) {
    for (const [key, { button: b, label }] of pillButtons) {
      const n = counts?.[key];
      b.textContent =
        typeof n === "number" ? `${label} ${n.toLocaleString()}` : label;
    }
  }
  function suggestedVfsPath(e) {
    if (e.isArchive || e.ext === "rpf") return `overrides/${e.name}`;
    if (/^(zdr|zft|zdd|ztd|zmap|ztyp|zmt|zbn|zcd|mrf)$/i.test(e.ext || "")) {
      return `stream/${e.name}`;
    }
    if (/^(awc|rel|dat)$/i.test(e.ext || "")) {
      return `overrides/x64/audio/sfx/${e.name}`;
    }
    return `overrides/${e.name}`;
  }
  function inspectEntry(e) {
    if (!chain.length) {
      ctx.inspect(e.name, {
        Type: "RPF9 Archive",
        Entries: (e.entryCount ?? "--").toLocaleString?.() || "--",
        Size: bytes(e.size),
        Path: e.path || e.name,
      });
      return;
    }
    const vfsPath = suggestedVfsPath(e);
    const actions = [
      ["Copy VFS Path", async () => { await copy(vfsPath); ctx.toast("Copied " + vfsPath); }],
    ];
    if (e.hash64) {
      actions.push(["Copy Hash64", async () => { await copy(e.hash64); ctx.toast("Copied " + e.hash64); }]);
    }
    if (!e.isArchive) {
      actions.push(["Extract File", () => extract(e)]);
    }
    ctx.inspect(
      e.name,
      {
        Type: (e.ext || e.kind || "--").toUpperCase(),
        Category: e.kind || "--",
        Size: bytes(e.size),
        Hash64: e.hash64 || "--",
        "VFS Override": vfsPath,
      },
      actions,
    );
  }
  root.append(bar, body);
  ctx.stage.append(root);
  const args = (e) => ({ archiveChain: chain, entryIndex: e.entryIndex });
  async function extract(e) {
    const r = await ctx.invoke("studio_extract_rpf_entry", {
      ...args(e),
      outPath: null,
    });
    ctx.toast(r.saved ? "Saved: " + r.path : "Extract canceled");
  }
  function breadcrumbs(extra) {
    crumbs.replaceChildren(
      button("All Archives", () => {
        chain = [];
        life.ready = load();
      }),
    );
    chain.forEach((c, i) => {
      crumbs.append(
        el("span", "muted", ">"),
        button(basename(c), () => {
          chain = chain.slice(0, i + 1);
          life.ready = load();
        }),
      );
    });
    if (extra) crumbs.append(el("span", "muted", "> " + extra));
  }
  async function openEntry(e) {
    if (e.isArchive || e.ext === "rpf") {
      chain = [...chain, e.name || "#" + e.entryIndex];
      life.ready = load();
      return;
    }
    if (/^(zdr|zdd|zft)$/i.test(e.ext)) {
      await ctx.show("models", { model: { ...e, archiveChain: [...chain] } });
      return;
    }
    if (["zcd", "mrf"].includes(e.ext)) {
      await ctx.show("animations", {
        asset: { ...e, archiveChain: [...chain] },
      });
      return;
    }
    if (e.ext === "ztd") {
      await dictionary(e);
      return;
    }
    await documentView(e);
  }
  async function documentView(e, initialTab) {
    placementLife?.dispose();
    configLife?.dispose();
    const id = ++seq;
    documentOpen = true;
    ctx.inspect(null);
    body.replaceChildren(el("div", "empty", "Reading document..."));
    try {
      const isZmap = e.ext.toLowerCase() === "zmap";
      const placementsPromise = isZmap
        ? ctx.invoke("studio_parse_zmap_entities", args(e)).then(
            (data) => ({ data }),
            (error) => ({ error }),
          )
        : null;
      const [d, explained] = await Promise.all([
        ctx.invoke("studio_read_rpf_xml", args(e)),
        ctx
          .invoke("studio_inspect_config_doc", { ...args(e), itemQuery: null })
          .catch((error) => ({ error: String(error.message || error) })),
      ]);
      if (!life.alive || id !== seq) return;
      breadcrumbs(d.name);
      body.replaceChildren();
      const toolbar = el("div", "toolbar"),
        editor = el("textarea", "xml-editor pane-scroll"),
        hex = el("pre", "hex-view pane-scroll"),
        feedback = el("div", "inline-feedback");
      editor.setAttribute("aria-label", "XML editor");
      const originalXml = d.text?.trim() ? d.text : explained.rawXml || "";
      const MAX_EDITABLE_XML = 1048576;
      const PREVIEW_XML_BYTES = 262144;
      const isHugeXml = originalXml.length > MAX_EDITABLE_XML;
      const xmlNotice = isHugeXml
        ? el(
            "div",
            "notice xml-truncated-notice",
            `XML preview truncated to first ${bytes(PREVIEW_XML_BYTES)} of ${bytes(originalXml.length)} (${bytes(d.size)} file). Use Visual Editor or Extract File for full content.`,
          )
        : null;
      if (xmlNotice) xmlNotice.hidden = true;
      editor.value = isHugeXml
        ? originalXml.slice(0, PREVIEW_XML_BYTES)
        : originalXml;
      editor.spellcheck = false;
      editor.readOnly =
        isHugeXml || !(d.text?.trim() ? d.editable : explained.editable);
      hex.textContent = (d.hexBytes || []).reduce(
        (out, b, i) =>
          out +
          (i % 16 === 0
            ? (i ? "\n" : "") + i.toString(16).padStart(8, "0") + "  "
            : "") +
          b.toString(16).padStart(2, "0") +
          " ",
        "",
      );
      const shown = d.hexBytes?.length || 0;
      if (shown < d.size)
        hex.prepend(el("span", "muted", `Preview truncated. Showing ${bytes(shown)} of ${bytes(d.size)}.\n\n`));
      hex.hidden = true;
      const visual = el("div", "config-visual pane-scroll");
      visual.hidden = true;
      const placements = el("div", "placements-host");
      placements.hidden = true;
      const selectTab = (tab) => {
        visual.hidden = tab !== "visual";
        if (xmlNotice) xmlNotice.hidden = tab !== "xml";
        editor.hidden = tab !== "xml";
        hex.hidden = tab !== "hex";
        placements.hidden = tab !== "placements";
        toolbar
          .querySelectorAll("[data-tab]")
          .forEach((b) =>
            b.setAttribute("aria-selected", String(b.dataset.tab === tab)),
          );
      };
      const tabButton = (label, tab) => {
        const b = button(label, () => selectTab(tab));
        b.dataset.tab = tab;
        b.setAttribute("role", "tab");
        return b;
      };
      const stage = button(
        "Stage XML Edit",
        () =>
          ctx.run(async () => {
            stage.disabled = true;
            try {
              await ctx.invoke("studio_stage_xml_edit", {
                ...args(e),
                xmlText: editor.value,
              });
              await ctx.refreshStaged();
              feedback.textContent = "Staged: " + d.name;
              ctx.toast(feedback.textContent);
            } catch (err) {
              feedback.textContent =
                "Not staged: " + String(err.message || err);
              stage.disabled = false;
            }
          }),
        "accent",
      );
      stage.disabled = true;
      editor.oninput = () =>
        (stage.disabled = editor.readOnly || editor.value === originalXml);
      toolbar.append(
        button("Back to archive", () => {
          life.ready = load();
        }),
        tabButton("Visual Editor", "visual"),
        tabButton("XML / Meta", "xml"),
        tabButton("Hex", "hex"),
        stage,
        button("Extract File", () => ctx.run(() => extract(e))),
      );
      if (isZmap)
        toolbar.insertBefore(tabButton("Placements", "placements"), stage);
      if (!explained.error) body.append(guide(explained));
      else
        visual.append(
          el("p", "muted", "Visual inspection unavailable: " + explained.error),
        );
      body.append(
        toolbar,
        visual,
        ...(xmlNotice ? [xmlNotice] : []),
        editor,
        hex,
        placements,
        feedback,
      );
      if (!explained.error)
        configLife = mountConfig(ctx, visual, explained, args(e), (xml) => {
          editor.value =
            xml && xml.length > MAX_EDITABLE_XML
              ? xml.slice(0, PREVIEW_XML_BYTES)
              : xml;
          stage.disabled = true;
        });
      selectTab(
        initialTab ||
          (isZmap ? "placements" : explained.items?.length ? "visual" : "xml"),
      );
      if (placementsPromise) {
        placements.textContent = "Loading placements...";
        const result = await placementsPromise;
        if (!life.alive || id !== seq) return;
        placements.replaceChildren();
        if (result.error)
          placements.textContent =
            "Placements unavailable: " +
            String(result.error.message || result.error);
        else placementLife = mountPlacements(ctx, placements, result.data);
      }
      body.classList.add("document-open");
      ctx.inspect(
        d.name,
        {
          Format: d.format,
          Size: bytes(d.size),
          Editable: d.editable ? "Yes" : "No",
        },
        [["Extract File", () => extract(e)]],
      );
    } catch (err) {
      if (life.alive && id === seq)
        body.replaceChildren(
          el("div", "empty", String(err.message || err)),
          button("Back to archive", () => {
            life.ready = load();
          }),
        );
    }
  }
  async function dictionary(e) {
    placementLife?.dispose();
    configLife?.dispose();
    const id = ++seq;
    documentOpen = true;
    body.replaceChildren(el("div", "empty", "Reading texture dictionary..."));
    try {
      const d = await ctx.invoke("studio_list_ztd_textures", args(e));
      if (!life.alive || id !== seq) return;
      breadcrumbs(e.name);
      body.replaceChildren();
      const list = el("div", "dictionary-list"),
        surface = el("div", "dictionary-surface"),
        canvas = el("canvas"),
        status = el("p", "muted");
      surface.append(canvas, status);
      body.append(
        button("Back to archive", () => {
          life.ready = load();
        }),
        list,
        surface,
      );
      let selected = 0,
        decodeSeq = 0;
      async function decode(t, i) {
        const request = ++decodeSeq;
        const payload = await ctx.invoke("studio_decode_ztd_texture_vimg1", {
          ...args(e),
          textureIndex: t.index ?? i,
          maxDim: 1024,
        });
        if (!life.alive || id !== seq || request !== decodeSeq) return;
        selected = t.index ?? i;
        const img = decodeImage(payload);
        canvas.width = img.width;
        canvas.height = img.height;
        canvas
          .getContext("2d")
          .putImageData(new ImageData(img.rgba, img.width, img.height), 0, 0);
        status.textContent = `${t.name || "Texture " + i} \u00b7 ${img.width} \u00d7 ${img.height}`;
        ctx.inspect(e.name, {
          Texture: t.name || i,
          Dimensions: `${img.width} \u00d7 ${img.height}`,
          Format: img.format,
        });
      }
      const textures = d.textures || d.entries || [];
      textures.forEach((t, i) =>
        list.append(
          button(t.name || t.keyHex || "Texture " + i, () =>
            ctx.run(() => decode(t, i)),
          ),
        ),
      );
      surface.append(
        button(
          "Export PNG",
          () =>
            ctx.run(async () => {
              const r = await ctx.invoke("studio_export_ztd_png", {
                ...args(e),
                textureIndex: selected,
                outPath: null,
              });
              ctx.toast(r.saved ? "Saved: " + r.path : "Export canceled");
            }),
          "accent",
        ),
      );
      if (textures.length) await decode(textures[0], 0);
    } catch (err) {
      if (life.alive && id === seq)
        body.replaceChildren(el("div", "empty", String(err.message || err)));
    }
  }
  async function load() {
    placementLife?.dispose();
    configLife?.dispose();
    const id = ++seq;
    documentOpen = false;
    ctx.inspect(null);
    body.classList.remove("document-open");
    pills.hidden = !chain.length;
    breadcrumbs();
    const PAGE_SIZE = 250;
    try {
      let entries = [];
      let total = 0;
      let serverPaged = false;
      if (chain.length) {
        const data = await ctx.invoke("studio_rpf_tree", {
          archiveChain: chain,
          query: search.value || null,
          filterKind: kind === "all" ? null : kind,
          sortBy,
          sortDir,
          offset: 0,
          limit: PAGE_SIZE,
        });
        if (!life.alive || id !== seq) return;
        entries = data.entries || [];
        total = data.total ?? entries.length;
        serverPaged = typeof data.offset === "number" && total > entries.length;
        updatePillCounts(data.kindCounts);
      } else {
        updatePillCounts(null);
        const needle = search.value.trim().toLowerCase();
        entries = ctx.state.bootstrap.rpfArchives
          .map((a) => ({
            ...a,
            isArchive: true,
            ext: "rpf",
            kind: "archive",
          }))
          .filter(
            (e) =>
              !/(?:\.dll|\.exe|\.xvd)$/i.test(e.name) &&
              (!needle || e.name.toLowerCase().includes(needle)),
          );
        if (sortBy === "name") {
          entries.sort((a, b) =>
            sortDir === "desc"
              ? b.name.localeCompare(a.name)
              : a.name.localeCompare(b.name),
          );
        } else if (sortBy === "size") {
          entries.sort((a, b) =>
            sortDir === "desc" ? b.size - a.size : a.size - b.size,
          );
        }
        total = entries.length;
      }
      if (!life.alive || id !== seq) return;
      const visible = entries.filter(
        (e) =>
          !/(?:\.dll|\.exe|\.xvd)$/i.test(e.name) &&
          (!chain.length || kind === "all" || e.kind === kind),
      );
      const effectiveTotal = serverPaged ? total : visible.length;
      const table = el("table", "archive-table"),
        thead = el("thead"),
        tr = el("tr"),
        tbody = el("tbody"),
        moreBar = el("div", "table-load-more");
      moreBar.hidden = true;
      const sortColumns = [
        ["name", "Name"],
        ["ext", "Type"],
        ["size", "Size"],
        [null, "Quick Action"],
      ];
      for (const [colKey, title] of sortColumns) {
        const th = el("th");
        if (colKey) {
          const arrow =
            sortBy === colKey ? (sortDir === "asc" ? " ▲" : " ▼") : "";
          const btn = button(title + arrow, () => {
            if (sortBy === colKey) {
              if (sortDir === "asc") sortDir = "desc";
              else {
                sortBy = null;
                sortDir = "asc";
              }
            } else {
              sortBy = colKey;
              sortDir = "asc";
            }
            life.ready = load();
          }, "th-sort");
          th.setAttribute(
            "aria-sort",
            sortBy === colKey
              ? sortDir === "asc"
                ? "ascending"
                : "descending"
              : "none",
          );
          th.append(btn);
        } else {
          th.textContent = title;
        }
        tr.append(th);
      }
      thead.append(tr);
      const makeRow = (e) => {
        const row = el("tr");
        row.tabIndex = 0;
        row.onfocus = () => inspectEntry(e);
        row.onclick = () =>
          ctx.run(() =>
            chain.length
              ? openEntry(e)
              : ((chain = [e.path]), (life.ready = load())),
          );
        row.onkeydown = (event) => {
          if (event.key === "Enter") {
            event.preventDefault();
            row.click();
          } else if (event.key === "ArrowDown") {
            event.preventDefault();
            row.nextElementSibling?.focus();
          } else if (event.key === "ArrowUp") {
            event.preventDefault();
            row.previousElementSibling?.focus();
          }
        };
        const nameCell = el("td", "asset-table-name", e.name);
        nameCell.title = e.hash64 ? `${e.name} (${e.hash64})` : e.name;
        row.append(
          nameCell,
          el("td", "muted", (e.ext || e.kind).toUpperCase()),
          el("td", "mono", bytes(e.size)),
        );
        const action = el("td");
        action.append(
          button(
            e.isArchive
              ? "Open archive"
              : e.kind === "model"
                ? "Open in 3D"
                : e.ext === "ztd"
                  ? "View textures"
                  : "Inspect",
            (event) => {
              event.stopPropagation();
              row.click();
            },
          ),
        );
        row.append(action);
        return row;
      };
      let rendered = 0;
      let loadingMore = false;
      const updateMoreBar = () => {
        moreBar.replaceChildren();
        if (rendered < effectiveTotal) {
          moreBar.hidden = false;
          const loadMoreBtn = button("Load more", async () => {
            if (loadingMore) return;
            if (!serverPaged) {
              appendClientSlice();
              return;
            }
            loadingMore = true;
            loadMoreBtn.disabled = true;
            try {
              const page = await ctx.invoke("studio_rpf_tree", {
                archiveChain: chain,
                query: search.value || null,
                filterKind: kind === "all" ? null : kind,
                sortBy,
                sortDir,
                offset: rendered,
                limit: PAGE_SIZE,
              });
              if (!life.alive || id !== seq) return;
              const frag = document.createDocumentFragment();
              for (const item of page.entries || []) frag.append(makeRow(item));
              tbody.append(frag);
              rendered += (page.entries || []).length;
              updateMoreBar();
            } catch (err) {
              if (life.alive) ctx.toast(String(err.message || err));
            } finally {
              loadingMore = false;
            }
          });
          moreBar.append(
            el(
              "span",
              "muted",
              `Showing ${rendered.toLocaleString()} of ${effectiveTotal.toLocaleString()} entries`,
            ),
            loadMoreBtn,
          );
        } else {
          moreBar.hidden = true;
        }
      };
      const appendClientSlice = () => {
        const nextEnd = Math.min(visible.length, rendered + PAGE_SIZE);
        const frag = document.createDocumentFragment();
        for (let i = rendered; i < nextEnd; i++) frag.append(makeRow(visible[i]));
        tbody.append(frag);
        rendered = nextEnd;
        updateMoreBar();
      };
      appendClientSlice();
      table.append(thead, tbody);
      body.replaceChildren();
      if (!chain.length) {
        const configs = await ctx.invoke("studio_list_game_configs", {
          query: search.value || null,
        });
        if (!life.alive || id !== seq) return;
        const quick = el("section", "game-configs");
        const quickGrid = el("div", "config-quick-grid pane-scroll");
        quick.append(
          el("div", "eyebrow", "GAME CONFIGS"),
          el("h2", "", "Change how the world works"),
          quickGrid,
        );
        for (const c of configs) {
          const b = button(
            "",
            () => {
              chain = [...c.archiveChain];
              life.ready = documentView({ ...c, ext: c.name.split(".").pop() });
            },
            "config-quick",
          );
          b.append(el("strong", "", c.name), el("small", "muted", c.summary));
          quickGrid.append(b);
        }
        body.append(quick, el("h2", "", "Raw RPF9 Archives"));
      }
      body.append(table, moreBar);
      if (!visible.length) {
        const empty = el("div", "empty");
        empty.append(
          el(
            "p",
            "",
            search.value.trim() || kind !== "all"
              ? `No archive entries match "${search.value.trim() || kind}".`
              : "This archive has no entries.",
          ),
        );
        const recovery = el("div", "card-actions");
        if (search.value.trim() || kind !== "all") {
          recovery.append(
            button("Clear filters", () => {
              search.value = "";
              kind = "all";
              for (const [k, { button: b }] of pillButtons) {
                b.classList.toggle("active", k === "all");
              }
              life.ready = load();
            }),
          );
        }
        if (chain.length) {
          recovery.append(
            button("Up to parent", () => {
              chain = chain.slice(0, -1);
              life.ready = load();
            }),
          );
        }
        if (recovery.childElementCount) empty.append(recovery);
        body.append(empty);
      }
    } catch (err) {
      if (life.alive && id === seq)
        body.replaceChildren(
          el("div", "empty", String(err.message || err)),
          button("Try again", () => {
            life.ready = load();
          }),
        );
    }
  }
  search.oninput = () => {
    clearTimeout(timer);
    timer = setTimeout(() => (life.ready = load()), 120);
  };
  search.onkeydown = (event) => {
    if (event.key === "Escape" && search.value) {
      event.preventDefault();
      search.value = "";
      life.ready = load();
    } else if (event.key === "ArrowDown") {
      event.preventDefault();
      body.querySelector(".archive-table tbody tr")?.focus();
    }
  };
  life.on(document, "keydown", (event) => {
    if (documentOpen) return;
    const tag = event.target?.tagName;
    const inInput = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
    if (((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "f") || (!inInput && event.key === "/")) {
      event.preventDefault();
      search.focus();
      search.select();
    } else if (!inInput && event.key === "Backspace" && chain.length) {
      event.preventDefault();
      chain = chain.slice(0, -1);
      life.ready = load();
    }
  });
  life.add(() => {
    ++seq;
    placementLife?.dispose();
    configLife?.dispose();
    clearTimeout(timer);
  });
  life.ready = options.entry ? documentView(options.entry, options.tab) : load();
  return life;
}
