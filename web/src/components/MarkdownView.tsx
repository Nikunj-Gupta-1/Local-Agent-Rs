import { memo, useMemo, useState } from 'react';
import ReactMarkdown from 'react-markdown';
import remarkGfm from 'remark-gfm';
import remarkMath from 'remark-math';
import rehypeKatex from 'rehype-katex';
import hljs from 'highlight.js/lib/common';
import powershell from 'highlight.js/lib/languages/powershell';
hljs.registerLanguage('powershell', powershell);
hljs.registerLanguage('ps1', powershell);
import { Check, Copy } from 'lucide-react';
import { HtmlWidgetBlock, MermaidBlock } from './WidgetFrame';

interface CodeBlockProps {
  language: string;
  code: string;
}

function CodeBlock({ language, code }: CodeBlockProps) {
  const [copied, setCopied] = useState(false);

  const highlighted = useMemo(() => {
    try {
      if (language && hljs.getLanguage(language)) {
        return hljs.highlight(code, { language }).value;
      }
      if (code.length <= 16_000) {
        return hljs.highlightAuto(code).value;
      }
    } catch {
      // Fallback to raw escaped text
    }
    return null;
  }, [code, language]);

  async function handleCopy() {
    try {
      await navigator.clipboard.writeText(code);
      setCopied(true);
      setTimeout(() => setCopied(false), 1600);
    } catch {
      // Clipboard may be restricted on insecure HTTP remote origins; fallback to execCommand
      const ta = document.createElement('textarea');
      ta.value = code;
      ta.style.position = 'fixed';
      ta.style.opacity = '0';
      document.body.appendChild(ta);
      ta.select();
      document.execCommand('copy');
      document.body.removeChild(ta);
      setCopied(true);
      setTimeout(() => setCopied(false), 1600);
    }
  }

  return (
    <div className="my-3 rounded-xl border border-slate-700/70 dark:border-slate-700/80 bg-slate-900 text-slate-100 overflow-hidden shadow-sm max-w-full">
      <div className="flex items-center justify-between px-3 py-1.5 bg-slate-800/90 border-b border-slate-700/70 text-[11px] text-slate-400">
        <span className="font-mono uppercase tracking-wider">{language || 'text'}</span>
        <button
          type="button"
          onClick={handleCopy}
          className="inline-flex items-center gap-1.5 px-2 py-1 rounded-md hover:bg-slate-700/80 text-slate-300 hover:text-white transition cursor-pointer min-h-7"
          title="Copy code block"
        >
          {copied ? (
            <>
              <Check className="w-3.5 h-3.5 text-emerald-400" />
              <span className="text-emerald-300">Copied</span>
            </>
          ) : (
            <>
              <Copy className="w-3.5 h-3.5" />
              <span>Copy</span>
            </>
          )}
        </button>
      </div>
      <div className="overflow-x-auto p-3.5 text-[13px] leading-relaxed font-mono">
        {highlighted ? (
          <pre className="m-0">
            <code
              className={`hljs ${language ? `language-${language}` : ''}`}
              dangerouslySetInnerHTML={{ __html: highlighted }}
            />
          </pre>
        ) : (
          <pre className="m-0 whitespace-pre">
            <code>{code}</code>
          </pre>
        )}
      </div>
    </div>
  );
}

interface MarkdownViewProps {
  content: string;
}

export const MarkdownView = memo(function MarkdownView({ content }: MarkdownViewProps) {
  return (
    <div className="prose-agent text-[14.5px] sm:text-[15px] text-slate-800 dark:text-slate-100 max-w-full">
      <ReactMarkdown
        remarkPlugins={[remarkGfm, remarkMath]}
        rehypePlugins={[rehypeKatex]}
        components={{
          code({ className, children, ...props }) {
            const raw = String(children ?? '');
            const match = /language-([\w+-]+)/.exec(className || '');
            const isBlock = Boolean(match) || raw.includes('\n');
            if (isBlock) {
              const lang = (match?.[1] ?? '').toLowerCase();
              const cleanCode = raw.replace(/\n$/, '');
              if (lang === 'mermaid') {
                return <MermaidBlock code={cleanCode} />;
              }
              if (lang === 'html-widget' || lang === 'widget') {
                return <HtmlWidgetBlock code={cleanCode} />;
              }
              return <CodeBlock language={lang} code={cleanCode} />;
            }
            return (
              <code
                {...props}
                className="px-1.5 py-0.5 rounded-md bg-slate-200/80 dark:bg-slate-800 text-indigo-700 dark:text-sky-300 font-mono text-[0.86em] break-all"
              >
                {children}
              </code>
            );
          },
          pre({ children }) {
            return <>{children}</>;
          },
          table({ children }) {
            return (
              <div className="overflow-x-auto my-3 rounded-lg border border-slate-300/60 dark:border-slate-700/70">
                <table className="m-0">{children}</table>
              </div>
            );
          },
          a({ href, children }) {
            return (
              <a href={href} target="_blank" rel="noreferrer noopener">
                {children}
              </a>
            );
          },
        }}
      >
        {content}
      </ReactMarkdown>
    </div>
  );
});
