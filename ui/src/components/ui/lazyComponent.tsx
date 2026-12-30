import { createElement, lazy, Suspense, type ComponentType, type ReactNode } from "react";

type PropsOf<C> = C extends ComponentType<infer P> ? P : never;

/**
 * A named export loaded on first render, so heavy views (terminals, the tree
 * canvas, settings, diffs) stay out of the entry chunk. It suspends inside its
 * own boundary, so the surrounding route never falls back to its pending state.
 */
export function lazyNamed<Module, Name extends keyof Module>(
  load: () => Promise<Module>,
  name: Name,
  fallback: ReactNode = null,
) {
  type Props = PropsOf<Module[Name]>;
  const Lazy = lazy(async () => ({ default: (await load())[name] as ComponentType<object> }));
  function LazyNamed(props: Props) {
    return <Suspense fallback={fallback}>{createElement(Lazy, props as object)}</Suspense>;
  }
  LazyNamed.displayName = `Lazy(${String(name)})`;
  return LazyNamed;
}
