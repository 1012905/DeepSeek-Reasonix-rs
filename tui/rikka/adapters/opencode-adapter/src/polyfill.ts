/** Node 20 还没有 Promise.withResolvers（22 才进标准），客户端的事件流要用 */

interface Resolvers<T> {
  promise: Promise<T>;
  resolve: (value: T | PromiseLike<T>) => void;
  reject: (reason?: unknown) => void;
}

const promise = Promise as unknown as {
  withResolvers?: <T>() => Resolvers<T>;
};

promise.withResolvers ??= function withResolvers<T>(): Resolvers<T> {
  let resolve!: (value: T | PromiseLike<T>) => void;
  let reject!: (reason?: unknown) => void;
  const deferred = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise: deferred, resolve, reject };
};
