/** Load a relative or URL ESM module on demand through one single dynamic-import site. */
export function loadModule<T>(specifier: string, parentUrl: string): Promise<T> {
  return import(new URL(specifier, parentUrl).href) as Promise<T>;
}
