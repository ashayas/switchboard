(() => {
  "use strict";

  const reduced = matchMedia("(prefers-reduced-motion: reduce)");

  // Pauses work while an element is off screen or the tab is hidden.
  function watch(el, onChange) {
    let seen = false;
    const update = () => onChange(seen && !document.hidden);
    new IntersectionObserver((es) => {
      seen = es[es.length - 1].isIntersecting;
      update();
    }).observe(el);
    document.addEventListener("visibilitychange", update);
  }

  // Sprites, drawn from the sheet that `go run -tags spritesheet .` writes.
  const TURN_MS = 9000;

  function startSprites(sheet) {
    const els = [...document.querySelectorAll(".sprite")];
    const most = Math.max(...sheet.sprites.map((s) => s.frames));
    const taken = new Set();

    // Like pickSprite in busy.go: a new turn never repeats the last sprite.
    function pick(prev) {
      let pool = sheet.sprites.filter((s) => s !== prev && !taken.has(s));
      if (!pool.length) pool = sheet.sprites.filter((s) => s !== prev);
      const s = pool[Math.floor(Math.random() * pool.length)];
      taken.delete(prev);
      taken.add(s);
      return s;
    }

    for (const el of els) {
      const k = parseInt(getComputedStyle(el).getPropertyValue("--k"), 10) || 2;
      const st = { el, k, sp: pick(null), frame: 0, since: 0, timer: 0, on: false };
      el.style.width = sheet.cellW * k + "px";
      el.style.height = sheet.cellH * k + "px";
      el.style.backgroundImage = "url(img/sprites.png)";
      el.style.backgroundSize = `${most * sheet.cellW * k}px ${sheet.sprites.length * sheet.cellH * k}px`;

      const show = () => {
        el.style.backgroundPosition =
          `${-st.frame * sheet.cellW * k}px ${-st.sp.row * sheet.cellH * k}px`;
      };
      const tick = () => {
        st.frame = (st.frame + 1) % st.sp.frames;
        st.since += sheet.frameMs;
        if (st.frame === 0 && st.since >= TURN_MS) {
          st.sp = pick(st.sp);
          st.since = 0;
        }
        show();
        st.timer = setTimeout(tick, sheet.frameMs);
      };
      const run = (on) => {
        clearTimeout(st.timer);
        st.on = on && !reduced.matches;
        if (reduced.matches) st.frame = st.sp.still;
        show();
        if (st.on) st.timer = setTimeout(tick, sheet.frameMs);
      };
      show();
      el.classList.add("ready");
      let visible = false;
      watch(el, (v) => run((visible = v)));
      reduced.addEventListener("change", () => run(visible));
    }
  }

  // Background: twinkling pixels on a coarse grid, in the sprites' palette.
  const CELL = 4;
  const FPS = 10;
  const PEAK = 0.35;
  const TINTS = ["inkFaint", "stWork", "stReady", "stNeed", "stFail"];

  const VERT = `#version 300 es
in vec2 p;
void main() { gl_Position = vec4(p, 0.0, 1.0); }`;

  const FRAG = `#version 300 es
precision mediump float;
uniform float u_time;
uniform vec3 u_pal[5];
out vec4 o;

float hash(vec2 p) {
  p = fract(p * vec2(123.34, 456.21));
  p += dot(p, p + 45.32);
  return fract(p.x * p.y);
}

vec3 tint(float h) {
  if (h < 0.55) return u_pal[0];
  if (h < 0.80) return u_pal[1];
  if (h < 0.90) return u_pal[2];
  if (h < 0.97) return u_pal[3];
  return u_pal[4];
}

void main() {
  vec2 cell = floor(gl_FragCoord.xy);
  vec3 col = vec3(0.0);
  float a = 0.0;
  for (int layer = 0; layer < 2; layer++) {
    float l = float(layer);
    float speed = mix(0.25, 0.6, l);
    vec2 c = cell + vec2(floor(u_time * speed) + l * 911.0, l * 37.0);
    if (hash(c) > mix(0.010, 0.004, l)) continue;
    float h2 = hash(c + 17.1);
    float h3 = hash(c + 3.7);
    float tw = 0.5 + 0.5 * sin(u_time * (0.4 + h2 * 0.9) + h3 * 6.2832);
    tw = floor(tw * 4.0) / 3.0;
    float k = tw * mix(0.55, 1.0, l) * ${PEAK.toFixed(2)};
    if (k > a) { a = k; col = tint(h3); }
  }
  o = vec4(col * a, a);
}`;

  function startField(host, palette) {
    const canvas = document.createElement("canvas");
    const gl = canvas.getContext("webgl2", { antialias: false, depth: false, powerPreference: "low-power" });
    if (!gl) return;

    const shader = (type, src) => {
      const s = gl.createShader(type);
      gl.shaderSource(s, src);
      gl.compileShader(s);
      return gl.getShaderParameter(s, gl.COMPILE_STATUS) ? s : null;
    };
    const vs = shader(gl.VERTEX_SHADER, VERT);
    const fs = shader(gl.FRAGMENT_SHADER, FRAG);
    if (!vs || !fs) return;
    const prog = gl.createProgram();
    gl.attachShader(prog, vs);
    gl.attachShader(prog, fs);
    gl.linkProgram(prog);
    if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) return;
    gl.useProgram(prog);

    gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
    const loc = gl.getAttribLocation(prog, "p");
    gl.enableVertexAttribArray(loc);
    gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);

    const rgb = (h) => [1, 3, 5].map((i) => parseInt(h.slice(i, i + 2), 16) / 255);
    gl.uniform3fv(gl.getUniformLocation(prog, "u_pal"), TINTS.flatMap((t) => rgb(palette[t])));
    const uTime = gl.getUniformLocation(prog, "u_time");

    host.appendChild(canvas);
    host.classList.add("ready");

    // One fragment per grid cell, scaled up with pixelated rendering, so the
    // cost does not grow with devicePixelRatio and needs no DPR cap.
    const size = () => {
      const cols = Math.ceil(host.clientWidth / CELL);
      const rows = Math.ceil(host.clientHeight / CELL);
      canvas.width = cols;
      canvas.height = rows;
      canvas.style.width = cols * CELL + "px";
      canvas.style.height = rows * CELL + "px";
      gl.viewport(0, 0, cols, rows);
    };

    const t0 = performance.now();
    const draw = (now) => {
      gl.uniform1f(uTime, reduced.matches ? 40 : (now - t0) / 1000);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
    };

    let raf = 0;
    let last = -Infinity;
    let on = false;
    const frame = (now) => {
      raf = requestAnimationFrame(frame);
      if (now - last < 1000 / FPS) return;
      last = now;
      draw(now);
    };
    const run = () => {
      cancelAnimationFrame(raf);
      raf = 0;
      if (on && !reduced.matches) raf = requestAnimationFrame(frame);
      else draw(performance.now());
    };

    new ResizeObserver(() => { size(); draw(performance.now()); }).observe(host);
    watch(host, (v) => { on = v; run(); });
    reduced.addEventListener("change", run);
  }

  // Played from here rather than with the autoplay attribute, which would download every clip on page load.
  // load() puts the poster back once a clip has played.
  function startClips() {
    for (const v of document.querySelectorAll("video.clip")) {
      let visible = false;
      const run = () => {
        if (visible && !reduced.matches) {
          v.play().catch(() => {});
        } else if (!v.paused) {
          v.pause();
        }
      };
      watch(v, (on) => { visible = on; run(); });
      reduced.addEventListener("change", () => {
        if (reduced.matches) {
          v.pause();
          v.load();
        }
        run();
      });
    }
  }

  function addCopyButtons() {
    for (const pre of document.querySelectorAll("#install pre")) {
      const wrap = document.createElement("div");
      wrap.className = "copyable";
      pre.replaceWith(wrap);
      wrap.append(pre);
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "copy";
      btn.textContent = "Copy";
      btn.setAttribute("aria-live", "polite");
      wrap.append(btn);
      let timer = 0;
      btn.addEventListener("click", async () => {
        try {
          await navigator.clipboard.writeText(pre.textContent.trim());
          btn.textContent = "Copied";
          btn.classList.add("done");
        } catch {
          btn.textContent = "Press Ctrl+C";
          getSelection().selectAllChildren(pre);
        }
        clearTimeout(timer);
        timer = setTimeout(() => {
          btn.textContent = "Copy";
          btn.classList.remove("done");
        }, 1500);
      });
    }
  }

  addCopyButtons();

  if (document.readyState === "complete") startClips();
  else addEventListener("load", startClips);

  const sheet = window.SPRITES;
  if (sheet) {
    startSprites(sheet);
    const host = document.querySelector(".field");
    if (host) startField(host, sheet.palette);
  }
})();
