(() => {
  const apply = Reflect.apply;
  const descriptor = Object.getOwnPropertyDescriptor;
  const typedArray = Object.getPrototypeOf(Uint8Array.prototype);
  const getTag = descriptor(typedArray, Symbol.toStringTag).get;
  const getBacking = descriptor(typedArray, "buffer").get;
  const getLength = descriptor(ArrayBuffer.prototype, "byteLength").get;
  const InvalidBuffer = TypeError;

  return function () {
    "use strict";
    if (apply(getTag, this, []) !== "Uint8Array") {
      throw new InvalidBuffer("Expected a Buffer");
    }
    const backing = apply(getBacking, this, []);
    try {
      apply(getLength, backing, []);
    } catch {
      throw new InvalidBuffer("SharedArrayBuffer-backed buffers are not supported");
    }
    return { __proto__: null, buffer: this };
  };
})()
