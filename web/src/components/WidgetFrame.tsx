import { useEffect, useId, useMemo, useState } from 'react';
import { Code2, Maximize2, Minimize2, Sparkles, AlertTriangle } from 'lucide-react';

let mermaidInitPromise: Promise<typeof import('mermaid')> | null = null;

async function getMermaid() {
  if (!mermaidInitPromise) {
    mermaidInitPromise = import('mermaid').then((m) => {
      m.default.initialize({
        startOnLoad: false,
        theme: document.documentElement.classList.contains('dark') ? 'dark' : 'default',
        securityLevel: 'strict',
      });
      return m;
    });
  }
  return mermaidInitPromise;
}

export function MermaidBlock({ code }: { code: string }) {
  const reactId = useId().replace(/:/g, '_');
  const [svg, setSvg] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [showRaw, setShowRaw] = useState(false);

  useEffect(() => {
    let cancelled = false;
    setError(null);
    getMermaid()
      .then((m) => m.default.render(`mmd_${reactId}_${Date.now()}`, code))
      .then((res) => {
        if (!cancelled) setSvg(res.svg);
      })
      .catch((err) => {
        if (!cancelled) {
          setSvg(null);
          setError(err instanceof Error ? err.message : 'Diagram render error');
        }
      });
    return () => {
      cancelled = true;
    };
  }, [code, reactId]);

  return (
    <div className="my-3 rounded-xl border border-indigo-500/25 bg-white dark:bg-slate-950 overflow-hidden shadow-xs">
      <div className="flex items-center justify-between px-3 py-1.5 bg-slate-100/90 dark:bg-slate-900 border-b border-slate-200/80 dark:border-slate-800 text-[11px] text-slate-500 dark:text-slate-400">
        <span className="font-semibold uppercase tracking-wider text-indigo-600 dark:text-indigo-300">
          Mermaid Diagram
        </span>
        <button
          type="button"
          onClick={() => setShowRaw((v) => !v)}
          className="inline-flex items-center gap-1 px-2 py-0.5 rounded hover:bg-slate-200 dark:hover:bg-slate-800 cursor-pointer"
        >
          <Code2 className="w-3.5 h-3.5" />
          {showRaw ? 'Diagram' : 'Source'}
        </button>
      </div>
      {showRaw || error ? (
        <div className="p-3 text-xs font-mono overflow-x-auto">
          {error && (
            <div className="mb-2 flex items-center gap-1.5 text-amber-500">
              <AlertTriangle className="w-3.5 h-3.5 shrink-0" />
              <span>{error}</span>
            </div>
          )}
          <pre className="m-0 whitespace-pre text-slate-700 dark:text-slate-200">{code}</pre>
        </div>
      ) : svg ? (
        <div
          className="p-4 overflow-x-auto flex justify-center"
          dangerouslySetInnerHTML={{ __html: svg }}
        />
      ) : (
        <div className="p-4 text-xs text-slate-400">Rendering diagram…</div>
      )}
    </div>
  );
}

/**
 * Strictly sandboxed inline interactive HTML widget:
 * - `sandbox="allow-scripts"` WITHOUT `allow-same-origin` -> null opaque origin, cannot read cookies or call Local Agent APIs
 * - Strict inline-only CSP prevents outbound network requests/data exfiltration
 * - Auto-resizes height cleanly via postMessage token
 */
export function HtmlWidgetBlock({ code }: { code: string }) {
  const widgetId = useId();
  const [height, setHeight] = useState(280);
  const [expanded, setExpanded] = useState(false);
  const [showSource, setShowSource] = useState(false);

  const srcDoc = useMemo(() => {
    const isDark = document.documentElement.classList.contains('dark');
    const resizeScript = `
      <script>
        (function() {
          var id = ${JSON.stringify(widgetId)};
          function postH() {
            var h = Math.max(document.documentElement.scrollHeight, document.body ? document.body.scrollHeight : 0, 120);
            parent.postMessage({ __local_agent_widget_id: id, height: Math.min(h + 12, 1200) }, '*');
          }
          window.addEventListener('load', postH);
          if (typeof ResizeObserver !== 'undefined') {
            new ResizeObserver(postH).observe(document.documentElement);
          }
          setTimeout(postH, 120);
          setTimeout(postH, 500);
        })();
      </script>`;
    return `<!doctype html>
<html>
<head>
  <meta charset="utf-8" />
  <meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:;" />
  <style>
    :root { color-scheme: ${isDark ? 'dark' : 'light'}; }
    body {
      margin: 0;
      padding: 12px;
      font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
      background: ${isDark ? '#0f172a' : '#ffffff'};
      color: ${isDark ? '#e2e8f0' : '#0f172a'};
    }
  </style>
</head>
<body>
${code}
${resizeScript}
</body>
</html>`;
  }, [code, widgetId]);

  useEffect(() => {
    function onMsg(ev: MessageEvent) {
      if (
        ev.data &&
        typeof ev.data === 'object' &&
        ev.data.__local_agent_widget_id === widgetId &&
        typeof ev.data.height === 'number'
      ) {
        setHeight(Math.max(120, Math.min(900, ev.data.height)));
      }
    }
    window.addEventListener('message', onMsg);
    return () => window.removeEventListener('message', onMsg);
  }, [widgetId]);

  return (
    <div
      className={`my-3 rounded-xl border border-sky-500/30 bg-white dark:bg-slate-950 overflow-hidden shadow-xs ${
        expanded ? 'fixed inset-4 z-50 flex flex-col shadow-2xl' : ''
      }`}
    >
      <div className="flex items-center justify-between px-3 py-1.5 bg-slate-100/90 dark:bg-slate-900 border-b border-slate-200/80 dark:border-slate-800 text-[11px] text-slate-500 dark:text-slate-400">
        <span className="inline-flex items-center gap-1.5 font-semibold uppercase tracking-wider text-sky-600 dark:text-sky-300">
          <Sparkles className="w-3.5 h-3.5" />
          Interactive Widget (Sandboxed)
        </span>
        <div className="flex items-center gap-1.5">
          <button
            type="button"
            onClick={() => setShowSource((v) => !v)}
            className="inline-flex items-center gap-1 px-2 py-0.5 rounded hover:bg-slate-200 dark:hover:bg-slate-800 cursor-pointer"
          >
            <Code2 className="w-3.5 h-3.5" />
            {showSource ? 'Preview' : 'HTML'}
          </button>
          <button
            type="button"
            onClick={() => setExpanded((v) => !v)}
            className="inline-flex items-center gap-1 px-2 py-0.5 rounded hover:bg-slate-200 dark:hover:bg-slate-800 cursor-pointer"
            title={expanded ? 'Exit fullscreen' : 'Expand widget'}
          >
            {expanded ? <Minimize2 className="w-3.5 h-3.5" /> : <Maximize2 className="w-3.5 h-3.5" />}
          </button>
        </div>
      </div>
      {showSource ? (
        <pre className="p-3 m-0 text-xs font-mono overflow-auto max-h-96 text-slate-700 dark:text-slate-200 whitespace-pre">
          {code}
        </pre>
      ) : (
        <iframe
          title="Sandboxed Interactive Widget"
          sandbox="allow-scripts"
          srcDoc={srcDoc}
          style={{ height: expanded ? '100%' : `${height}px` }}
          className="w-full border-0 bg-white dark:bg-slate-950 flex-1"
        />
      )}
    </div>
  );
}
