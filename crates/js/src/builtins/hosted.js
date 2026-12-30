(function(asyncIterator, iterator, apply, isConstructor, define, sized, arrayOf, fail) {
  "use strict";
  return {
    async fromAsync(items, mapper = undefined, thisArg = undefined) {
      const maps = mapper !== undefined;
      if (maps && typeof mapper !== "function") {
        fail("The mapper is not a function");
      }
      let source;
      const method = items[asyncIterator];
      if (method !== undefined && method !== null) {
        if (typeof method !== "function") {
          fail("Symbol.asyncIterator is not a function");
        }
        source = {
          __proto__: null,
          [asyncIterator]: () => apply(method, items),
        };
      } else {
        const method = items[iterator];
        if (method !== undefined && method !== null) {
          if (typeof method !== "function") {
            fail("Symbol.iterator is not a function");
          }
          source = {
            __proto__: null,
            [iterator]: () => apply(method, items),
          };
        }
      }
      let index = 0;
      if (source) {
        const result = isConstructor(this) ? new this() : [];
        for await (const item of source) {
          define(
            result,
            index,
            maps ? await apply(mapper, thisArg, item, index) : item,
          );
          index++;
        }
        result.length = index;
        return result;
      }
      const pair = sized(items);
      const list = pair[0];
      const length = pair[1];
      const result = isConstructor(this) ? new this(length) : arrayOf(length);
      for (; index < length; index++) {
        const item = await list[index];
        define(
          result,
          index,
          maps ? await apply(mapper, thisArg, item, index) : item,
        );
      }
      result.length = length;
      return result;
    },
  };
});
