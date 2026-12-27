/**
 * The Observable API. It runs once in every realm that asks for it and defines
 * `Observable`, `Subscriber` and `EventTarget.prototype.when` there.
 *
 * @param {object} global The global object of the realm.
 * @param {object} targets The prototype of event targets in the realm.
 */
(function (global, targets) {
  "use strict";
  const { AbortController, AbortSignal, Promise, TypeError, RangeError, WeakMap, Symbol, Object, Reflect } = global;
  const listen = targets.addEventListener;
  const report = global.reportError;
  const anySignal = AbortSignal.any;
  const closed = Object.getOwnPropertyDescriptor(global, "closed");
  const algorithms = new WeakMap();
  const secret = {};
  /** Adds an observer to a subscriber; set by the class. */
  let join;

  /** Reports whether the window of the realm is still shown. */
  const isShown = () => !closed || !Reflect.apply(closed.get, global, []);

  /** Hands an exception to the global error handler. */
  const fail = (error) => Reflect.apply(report, global, [error]);

  /** Calls a function of the program and reports what it throws. */
  const attempt = (run) => {
    try {
      run();
    } catch (error) {
      fail(error);
    }
  };

  /**
   * Runs a function once a signal aborts, before the listeners of a signal of
   * a subscriber are told. Returns a function that forgets it again.
   */
  const onAbort = (signal, run) => {
    const known = algorithms.get(signal);
    if (known) {
      known.add(run);
      return () => known.delete(run);
    }
    const controller = new AbortController();
    Reflect.apply(listen, signal, ["abort", () => run(), { once: true, signal: controller.signal }]);
    return () => controller.abort();
  };

  /** Fails unless a value is a function, and returns it. */
  const callable = (value, what) => {
    if (typeof value !== "function") throw new TypeError(`${what} is not a function`);
    return value;
  };

  /** Returns a value as a dictionary. */
  const dictionary = (value) => {
    if (value === undefined || value === null) return {};
    if (typeof value !== "object" && typeof value !== "function") throw new TypeError("The value is not an object");
    return value;
  };

  /** Reads the functions of a dictionary, in the order of their names. */
  const functions = (value, names) => {
    const given = dictionary(value);
    const found = {};
    for (const name of names) {
      const member = given[name];
      if (member !== undefined) found[name] = callable(member, name).bind(undefined);
    }
    return found;
  };

  /** Returns the signal the options of a subscription name. */
  const signalOf = (options) => {
    const signal = dictionary(options).signal;
    if (signal !== undefined && !(signal instanceof AbortSignal) && !(Object.prototype.toString.call(signal) === "[object AbortSignal]")) {
      throw new TypeError("The signal is not an AbortSignal");
    }
    return signal;
  };

  class Subscriber {
    #observers = [];
    #teardowns = [];
    #controller = new AbortController();
    #active = true;

    constructor(...given) {
      if (given[0] !== secret) throw new TypeError("Illegal constructor");
      const signal = this.#controller.signal;
      const list = new Set();
      algorithms.set(signal, list);
      Reflect.apply(listen, signal, ["abort", () => {
        for (const run of [...list]) {
          if (list.delete(run)) run();
        }
      }]);
    }

    get active() {
      return this.#active;
    }

    get signal() {
      return this.#controller.signal;
    }

    next(value) {
      if (arguments.length < 1) throw new TypeError("1 argument required");
      if (!this.#active || !isShown()) return;
      for (const observer of [...this.#observers]) observer.next(value);
    }

    error(error) {
      if (arguments.length < 1) throw new TypeError("1 argument required");
      if (!isShown()) return;
      if (!this.#active) return fail(error);
      const observers = [...this.#observers];
      this.#close(error);
      for (const observer of observers) observer.error(error);
    }

    complete() {
      if (!this.#active || !isShown()) return;
      const observers = [...this.#observers];
      this.#close();
      for (const observer of observers) observer.complete();
    }

    addTeardown(teardown) {
      callable(teardown, "teardown");
      if (!isShown()) return;
      if (this.#active) this.#teardowns.push(teardown);
      else attempt(() => teardown());
    }

    /** Ends the subscription for all its observers. */
    #close(reason) {
      if (!this.#active) return;
      this.#active = false;
      this.#observers = [];
      this.#controller.abort(reason);
      const teardowns = this.#teardowns;
      this.#teardowns = [];
      for (let at = teardowns.length - 1; at >= 0; at -= 1) {
        if (!isShown()) return;
        attempt(() => teardowns[at]());
      }
    }

    /**
     * Adds an observer of a subscription that stays until its signal aborts,
     * the last one to leave ending it.
     */
    static {
      join = (subscriber, observer, signal) => {
        subscriber.#observers.push(observer);
        if (!signal) return;
        const leave = () => {
          if (!subscriber.#active) return;
          const at = subscriber.#observers.indexOf(observer);
          if (at >= 0) subscriber.#observers.splice(at, 1);
          if (subscriber.#observers.length === 0) subscriber.#close(signal.reason);
        };
        if (signal.aborted) leave();
        else onAbort(signal, leave);
      };
    }
  }

  /** Subscribes an observer that has all three functions, or fewer. */
  let subscribeTo;

  class Observable {
    #callback;
    #subscriber = null;

    constructor(callback) {
      this.#callback = callable(callback, "callback");
    }

    static {
      subscribeTo = (observable, given, signal) => {
        if (!isShown()) return;
        const observer = {
          next: (value) => given.next && attempt(() => given.next(value)),
          error: (error) => (given.error ? attempt(() => given.error(error)) : fail(error)),
          complete: () => given.complete && attempt(() => given.complete()),
        };
        const running = observable.#subscriber;
        if (running && running.active) {
          join(running, observer, signal);
          return;
        }
        const subscriber = new Subscriber(secret);
        observable.#subscriber = subscriber;
        join(subscriber, observer, signal);
        try {
          observable.#callback.call(undefined, subscriber);
        } catch (error) {
          subscriber.error(error);
        }
      };
    }

    subscribe(observer = {}, options = {}) {
      this.#callback;
      const given = typeof observer === "function"
        ? { next: observer.bind(undefined) }
        : functions(observer, ["complete", "error", "next"]);
      subscribeTo(this, given, signalOf(options));
    }

    static from(value) {
      if (value !== null && typeof value === "object" && #callback in value) return value;
      if (value === null || (typeof value !== "object" && typeof value !== "function")) {
        throw new TypeError("The value cannot be converted to an Observable");
      }
      const asynchronous = value[Symbol.asyncIterator];
      if (asynchronous !== undefined && asynchronous !== null) {
        callable(asynchronous, "Symbol.asyncIterator");
        return fromIterable(value, Symbol.asyncIterator, true);
      }
      const synchronous = value[Symbol.iterator];
      if (synchronous !== undefined && synchronous !== null) {
        callable(synchronous, "Symbol.iterator");
        return fromIterable(value, Symbol.iterator, false);
      }
      if (value instanceof Promise || Object.prototype.toString.call(value) === "[object Promise]") {
        return new Observable((subscriber) => {
          value.then(
            (result) => {
              subscriber.next(result);
              subscriber.complete();
            },
            (error) => subscriber.error(error),
          );
        });
      }
      throw new TypeError("The value cannot be converted to an Observable");
    }

    takeUntil(value) {
      this.#callback;
      const notifier = Observable.from(value);
      return new Observable((subscriber) => {
        const end = () => subscriber.complete();
        subscribeTo(notifier, { next: end, error: end }, subscriber.signal);
        if (!subscriber.active) return;
        forward(this, subscriber, {});
      });
    }

    map(mapper) {
      this.#callback;
      callable(mapper, "mapper");
      return new Observable((subscriber) => {
        let index = 0;
        forward(this, subscriber, {
          next: (value) => {
            let mapped;
            try {
              mapped = mapper(value, index++);
            } catch (error) {
              return subscriber.error(error);
            }
            subscriber.next(mapped);
          },
        });
      });
    }

    filter(predicate) {
      this.#callback;
      callable(predicate, "predicate");
      return new Observable((subscriber) => {
        let index = 0;
        forward(this, subscriber, {
          next: (value) => {
            let matches;
            try {
              matches = predicate(value, index++);
            } catch (error) {
              return subscriber.error(error);
            }
            if (matches) subscriber.next(value);
          },
        });
      });
    }

    take(amount) {
      this.#callback;
      const count = unsigned(amount);
      return new Observable((subscriber) => {
        let left = count;
        if (left === 0) return subscriber.complete();
        forward(this, subscriber, {
          next: (value) => {
            left -= 1;
            subscriber.next(value);
            if (left === 0) subscriber.complete();
          },
        });
      });
    }

    drop(amount) {
      this.#callback;
      const count = unsigned(amount);
      return new Observable((subscriber) => {
        let left = count;
        forward(this, subscriber, {
          next: (value) => {
            if (left > 0) left -= 1;
            else subscriber.next(value);
          },
        });
      });
    }

    flatMap(mapper) {
      this.#callback;
      callable(mapper, "mapper");
      return new Observable((subscriber) => {
        const waiting = [];
        let busy = false;
        let done = false;
        let index = 0;
        const run = (value) => {
          let inner;
          try {
            inner = Observable.from(mapper(value, index++));
          } catch (error) {
            return subscriber.error(error);
          }
          forward(inner, subscriber, {
            complete: () => {
              if (waiting.length > 0) return run(waiting.shift());
              busy = false;
              if (done) subscriber.complete();
            },
          });
        };
        forward(this, subscriber, {
          next: (value) => {
            if (busy) return waiting.push(value);
            busy = true;
            run(value);
          },
          complete: () => {
            done = true;
            if (!busy && waiting.length === 0) subscriber.complete();
          },
        });
      });
    }

    switchMap(mapper) {
      this.#callback;
      callable(mapper, "mapper");
      return new Observable((subscriber) => {
        let running = null;
        let done = false;
        let index = 0;
        forward(this, subscriber, {
          next: (value) => {
            if (running) running.abort();
            const own = new AbortController();
            running = own;
            let inner;
            try {
              inner = Observable.from(mapper(value, index++));
            } catch (error) {
              return subscriber.error(error);
            }
            subscribeTo(inner, {
              next: (made) => subscriber.next(made),
              error: (error) => subscriber.error(error),
              complete: () => {
                if (running !== own) return;
                running = null;
                if (done) subscriber.complete();
              },
            }, anySignal.call(AbortSignal, [own.signal, subscriber.signal]));
          },
          complete: () => {
            done = true;
            if (!running) subscriber.complete();
          },
        });
      });
    }

    inspect(inspector = {}) {
      this.#callback;
      const given = typeof inspector === "function"
        ? { next: inspector.bind(undefined) }
        : functions(inspector, ["abort", "complete", "error", "next", "subscribe"]);
      return new Observable((subscriber) => {
        if (given.subscribe) {
          try {
            given.subscribe();
          } catch (error) {
            return subscriber.error(error);
          }
        }
        let forget = () => {};
        if (given.abort) {
          forget = onAbort(subscriber.signal, () => attempt(() => given.abort(subscriber.signal.reason)));
        }
        const pass = (name, list) => {
          if (name !== "next") forget();
          if (given[name]) {
            try {
              given[name](...list);
            } catch (error) {
              forget();
              return subscriber.error(error);
            }
          }
          subscriber[name](...list);
        };
        forward(this, subscriber, {
          next: (value) => pass("next", [value]),
          error: (error) => pass("error", [error]),
          complete: () => pass("complete", []),
        });
      });
    }

    catch(callback) {
      this.#callback;
      callable(callback, "callback");
      return new Observable((subscriber) => {
        forward(this, subscriber, {
          error: (error) => {
            let inner;
            try {
              inner = Observable.from(callback(error));
            } catch (thrown) {
              return subscriber.error(thrown);
            }
            forward(inner, subscriber, {});
          },
        });
      });
    }

    finally(callback) {
      this.#callback;
      callable(callback, "callback");
      return new Observable((subscriber) => {
        subscriber.addTeardown(() => callback());
        forward(this, subscriber, {});
      });
    }

    toArray(options = {}) {
      return consume(() => this.#callback, this, options, (resolve) => {
        const values = [];
        return { next: (value) => values.push(value), complete: () => resolve(values) };
      });
    }

    forEach(visitor, options = {}) {
      return consume(() => this.#callback, this, options, (resolve, reject) => {
        callable(visitor, "callback");
        let index = 0;
        return {
          next: (value) => {
            try {
              visitor(value, index++);
            } catch (error) {
              reject(error);
            }
          },
          complete: () => resolve(undefined),
        };
      });
    }

    every(predicate, options = {}) {
      return consume(() => this.#callback, this, options, (resolve, reject) => {
        callable(predicate, "predicate");
        let index = 0;
        return {
          next: (value) => {
            try {
              if (!predicate(value, index++)) resolve(false);
            } catch (error) {
              reject(error);
            }
          },
          complete: () => resolve(true),
        };
      });
    }

    first(options = {}) {
      return consume(() => this.#callback, this, options, (resolve, reject) => ({
        next: (value) => resolve(value),
        complete: () => reject(new RangeError("The Observable emitted no value")),
      }));
    }

    last(options = {}) {
      return consume(() => this.#callback, this, options, (resolve, reject) => {
        let seen = false;
        let latest;
        return {
          next: (value) => {
            seen = true;
            latest = value;
          },
          complete: () => (seen ? resolve(latest) : reject(new RangeError("The Observable emitted no value"))),
        };
      });
    }

    find(predicate, options = {}) {
      return consume(() => this.#callback, this, options, (resolve, reject) => {
        callable(predicate, "predicate");
        let index = 0;
        return {
          next: (value) => {
            try {
              if (predicate(value, index++)) resolve(value);
            } catch (error) {
              reject(error);
            }
          },
          complete: () => resolve(undefined),
        };
      });
    }

    some(predicate, options = {}) {
      return consume(() => this.#callback, this, options, (resolve, reject) => {
        callable(predicate, "predicate");
        let index = 0;
        return {
          next: (value) => {
            try {
              if (predicate(value, index++)) resolve(true);
            } catch (error) {
              reject(error);
            }
          },
          complete: () => resolve(false),
        };
      });
    }

    reduce(reducer, ...rest) {
      const [initial, options = {}] = rest;
      return consume(() => this.#callback, this, options, (resolve, reject) => {
        callable(reducer, "reducer");
        let has = initial !== undefined;
        let total = initial;
        let index = 0;
        return {
          next: (value) => {
            if (!has) {
              has = true;
              total = value;
              index += 1;
              return;
            }
            try {
              total = reducer(total, value, index++);
            } catch (error) {
              reject(error);
            }
          },
          complete: () => (has ? resolve(total) : reject(new TypeError("Reduce of an empty Observable with no initial value"))),
        };
      });
    }
  }

  /** Returns a number as an `unsigned long long`. */
  const unsigned = (value) => {
    const number = Math.trunc(+value);
    if (!Number.isFinite(number)) return 0;
    return number < 0 ? 18446744073709551616 + number : number;
  };

  /**
   * Subscribes to a source on behalf of a subscriber, passing on what the
   * handlers do not take themselves.
   */
  const forward = (source, subscriber, handlers) => {
    subscribeTo(source, {
      next: handlers.next ?? ((value) => subscriber.next(value)),
      error: handlers.error ?? ((error) => subscriber.error(error)),
      complete: handlers.complete ?? (() => subscriber.complete()),
    }, subscriber.signal);
  };

  /**
   * Returns a promise for what observing a source makes. `observe` is given the
   * functions that settle it and returns the observer; settling ends the
   * subscription.
   */
  const consume = (check, source, options, observe) =>
    new Promise((resolve, reject) => {
      check();
      const controller = new AbortController();
      const given = signalOf(options);
      const signal = given ? anySignal.call(AbortSignal, [controller.signal, given]) : controller.signal;
      const observer = observe(
        (value) => {
          resolve(value);
          controller.abort();
        },
        (error) => {
          reject(error);
          controller.abort(error);
        },
      );
      if (signal.aborted) return reject(signal.reason);
      onAbort(signal, () => reject(signal.reason));
      observer.error = (error) => reject(error);
      subscribeTo(source, observer, signal);
    });

  /** Returns an Observable over what an iterable yields. */
  const fromIterable = (value, symbol, isAsync) =>
    new Observable((subscriber) => {
      const signal = subscriber.signal;
      if (signal.aborted) return;
      let iterator;
      let next;
      try {
        const method = callable(value[symbol], "iterator method");
        iterator = method.call(value);
        if (iterator === null || (typeof iterator !== "object" && typeof iterator !== "function")) {
          throw new TypeError("The iterator is not an object");
        }
        next = iterator.next;
      } catch (error) {
        return subscriber.error(error);
      }
      if (signal.aborted) return;
      const forget = onAbort(signal, () => {
        try {
          const close = iterator.return;
          if (close === undefined || close === null) return;
          const result = callable(close, "return").call(iterator, signal.reason);
          if (isAsync) Promise.resolve(result).then(undefined, () => {});
        } catch (error) {
          fail(error);
        }
      });

      /** Hands on a result, and reports whether there are more. */
      const take = (result) => {
        let done;
        let item;
        try {
          if (result === null || (typeof result !== "object" && typeof result !== "function")) {
            throw new TypeError("The result is not an object");
          }
          done = result.done;
          if (!done) item = result.value;
        } catch (error) {
          forget();
          subscriber.error(error);
          return false;
        }
        if (done) {
          forget();
          subscriber.complete();
          return false;
        }
        subscriber.next(item);
        return true;
      };

      /** Ends the subscription because the iterator failed. */
      const broke = (error) => {
        forget();
        if (!signal.aborted) subscriber.error(error);
      };

      if (isAsync) {
        const step = () => {
          if (signal.aborted) return;
          let pending;
          try {
            pending = Promise.resolve(next.call(iterator));
          } catch (error) {
            pending = Promise.reject(error);
          }
          pending.then((result) => {
            if (!signal.aborted && take(result)) step();
          }, broke);
        };
        step();
        return;
      }
      while (!signal.aborted) {
        let result;
        try {
          result = next.call(iterator);
        } catch (error) {
          return broke(error);
        }
        if (!take(result)) return;
      }
    });

  const when = {
    when(type, options = {}) {
      const target = this ?? global;
      if (arguments.length < 1) throw new TypeError("1 argument required");
      const name = `${type}`;
      const given = dictionary(options);
      const capture = !!given.capture;
      const passive = given.passive;
      return new Observable((subscriber) => {
        if (subscriber.signal.aborted) return;
        const settings = { capture, signal: subscriber.signal };
        if (passive !== undefined) settings.passive = !!passive;
        Reflect.apply(listen, target, [name, (event) => subscriber.next(event), settings]);
      });
    },
  }.when;

  Object.defineProperty(Observable, "from", { enumerable: true });
  for (const [name, made] of [["Observable", Observable], ["Subscriber", Subscriber]]) {
    for (const key of Object.getOwnPropertyNames(made.prototype)) {
      if (key !== "constructor") Object.defineProperty(made.prototype, key, { enumerable: true });
    }
    Object.defineProperty(made.prototype, Symbol.toStringTag, { value: name, configurable: true });
    Object.defineProperty(global, name, { value: made, writable: true, configurable: true });
  }
  Object.defineProperty(targets, "when", { value: when, writable: true, enumerable: true, configurable: true });
})
