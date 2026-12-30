# import-meta-env

`@swc/plugin-import-meta-env` transforms `import.meta.env` to `process.env`.
This is the official SWC plugin based on [swc-plugin-import-meta-env](https://github.com/Codex-/swc-plugin-import-meta-env) by Alex Miller.

## Install

```sh
npm install --save-dev @swc/plugin-import-meta-env
```

## Usage

Add the plugin to your `.swcrc`:

```json
{
  "jsc": {
    "experimental": {
      "plugins": [["@swc/plugin-import-meta-env", {}]]
    }
  }
}
```

```js
// Input
const env = import.meta.env;
const mode = import.meta.env.MODE;
const value = import.meta.env["KEY"];

// Output
const env = process.env;
const mode = process.env.MODE;
const value = process.env["KEY"];
```

The plugin has no configuration options. It only replaces the `import.meta.env`
expression. Other expressions, such as `import.meta.url` and `import.meta["env"]`,
remain unchanged.

The runtime must provide `process.env`. The plugin does not load `.env` files,
inline environment values, or provide Vite-specific environment variables.

To migrate from `swc-plugin-import-meta-env`, install `@swc/plugin-import-meta-env`
and replace the package name in your plugin configuration.

# @swc/plugin-import-meta-env

## 0.2.8

### Patch Changes

- e4e5092: Update swc_core to 89.0.0.

## 0.2.7

### Patch Changes

- 0953ca5: Update swc_core to 88.0.0.

## 0.2.6

### Patch Changes

- ee52d8c: Update swc_core to 87.0.2.

## 0.2.5

### Patch Changes

- Update swc_core to 87.0.0.

## 0.2.4

### Patch Changes

- 460a0ba: Update swc_core to 86.0.1.

## 0.2.3

### Patch Changes

- Update swc_core to 85.0.0.

## 0.2.2

### Patch Changes

- ea2665b: Update swc_core to 84.0.1.

## 0.2.1

### Patch Changes

- Update swc_core to 83.0.0.

## 0.2.0

### Minor Changes

- 5811626: Add the official import-meta-env plugin to transform `import.meta.env` to `process.env`.
- 1fa243d: Update swc_core to 82.2.0.
