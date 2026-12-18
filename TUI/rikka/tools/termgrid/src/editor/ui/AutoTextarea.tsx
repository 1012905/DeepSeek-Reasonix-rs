import { forwardRef, useCallback, useLayoutEffect, useRef, type TextareaHTMLAttributes } from 'react';

interface AutoTextareaProps extends TextareaHTMLAttributes<HTMLTextAreaElement> {
  minRows?: number;
  maxRows?: number;
}

// 内容框原语：按实际行数撑高，minRows 起步、maxRows 封顶，超出在框内滚动
export const AutoTextarea = forwardRef<HTMLTextAreaElement, AutoTextareaProps>(
  function AutoTextarea({ minRows = 1, maxRows = 3, value, ...rest }, forwardedRef) {
    const ref = useRef<HTMLTextAreaElement | null>(null);

    const setRef = useCallback(
      (node: HTMLTextAreaElement | null) => {
        ref.current = node;
        if (typeof forwardedRef === 'function') forwardedRef(node);
        else if (forwardedRef) forwardedRef.current = node;
      },
      [forwardedRef],
    );

    // 先压到 0 再读 scrollHeight，否则已撑高的框会把 scrollHeight 顶在下限上；
    // 量高度会临时收框，记下滚动位置，贴底时量完仍贴回底，保证光标在视野内
    const fit = useCallback(() => {
      const element = ref.current;
      if (!element) return;
      const style = getComputedStyle(element);
      const line = parseFloat(style.lineHeight) || parseFloat(style.fontSize) * 1.4;
      const border = parseFloat(style.borderTopWidth) + parseFloat(style.borderBottomWidth);
      const chrome = parseFloat(style.paddingTop) + parseFloat(style.paddingBottom) + border;
      const scroll = element.scrollTop;
      const atBottom = scroll + element.clientHeight >= element.scrollHeight - 1;
      element.style.height = '0px';
      const needed = element.scrollHeight + border;
      const max = line * maxRows + chrome;
      element.style.height = `${Math.min(Math.max(needed, line * minRows + chrome), max)}px`;
      element.style.overflowY = needed > max ? 'auto' : 'hidden';
      element.scrollTop = atBottom ? element.scrollHeight : scroll;
    }, [minRows, maxRows]);

    useLayoutEffect(() => {
      fit();
    }, [fit, value]);

    // 栏宽拖动会重排折行，宽度变了再量一次
    useLayoutEffect(() => {
      const element = ref.current;
      if (!element) return;
      let width = element.clientWidth;
      const observer = new ResizeObserver(() => {
        if (element.clientWidth === width) return;
        width = element.clientWidth;
        fit();
      });
      observer.observe(element);
      return () => observer.disconnect();
    }, [fit]);

    return <textarea {...rest} ref={setRef} value={value} />;
  },
);
