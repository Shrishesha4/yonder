# A small guide to the night sky

You need **no telescope** for this. A dark place, some patience and *warm clothes* are enough. ~~A clear sky helps.~~
A clear sky is needed. See [how to find them](#how-to-find-them), or the [drawing](stars.svg) beside this file.

> [!TIP]
> Give your eyes twenty minutes in the dark. One look at a phone, and they start again.

| Star   | Constellation | Magnitude | Seen best in |
|:-------|:--------------|----------:|:-------------|
| Sirius | Canis Major   |     −1.46 | winter       |
| Vega   | Lyra          |      0.03 | summer       |
| Deneb  | Cygnus        |      1.25 | summer       |

![Three stars and the lines between them](stars.svg)

## How to find them

1. Find the *Big Dipper*.
2. Follow its handle in a curve:
   - first comes **Arcturus**,
   - then **Spica**.
3. In summer, look up. The brightest one is Vega.

- [x] Vega
- [ ] Altair
- [ ] Deneb

```rust
/// How much brighter one star is than another
fn times_brighter(a: f64, b: f64) -> f64 {
    2.512_f64.powf(b - a)
}
```

Press <kbd>Space</kbd> to close this. The `magnitude` counts backwards[^1].

[^1]: The brighter a star, the smaller the number. Blame the ancient Greeks.
