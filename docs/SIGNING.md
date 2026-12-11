# Signing and updates

Renderd is free, and so is everything that signs and updates it. This page
lists the one-time steps that only the repository owner can do, and what
each one changes.

## 1. Update key (needed for updates in the app)

The desktop app installs an update only when `latest.json` in the release is
signed by the key in `crates/renderd-desktop/update-key.pub`.

```sh
cargo run -p update-key -- new
gh secret set RENDERD_UPDATE_KEY --repo Ad1th/Renderd < ~/.renderd/update-signing-key
git add crates/renderd-desktop/update-key.pub && git commit -m "build: add the update key"
```

Keep a copy of `~/.renderd/update-signing-key` in a password manager. If it is
lost, apps already installed can never update again by themselves.

Without the secret, a release still builds but has no `latest.json`, and the
apps keep the version they have.

## 2. Windows code signing (SignPath Foundation, free for open source)

Windows SmartScreen warns about unsigned installers. SignPath Foundation
signs open source projects for free with its own certificate.

1. Apply at https://signpath.org/apply with the repository URL.
2. When approved, in SignPath make a project with slug `renderd`, a signing
   policy `release-signing`, and two artifact configurations:
   - `programs`: a zip whose `*.exe` files are signed (Authenticode).
   - `installer`: a zip holding `renderd-setup-*.exe`, signed (Authenticode).
3. Link the project to this GitHub repository (Trusted Build System: GitHub).
4. In GitHub, Settings, Secrets and variables, Actions:
   - secret `SIGNPATH_API_TOKEN`: a SignPath CI user token
   - variable `SIGNPATH_ORGANIZATION_ID`: the SignPath organization id
   - optional variables `SIGNPATH_PROJECT_SLUG` and `SIGNPATH_POLICY_SLUG`
     when the slugs differ from the ones above.

The next release tag then signs every `.exe` and the installer. Pull requests
and releases without the token stay unsigned.

## 3. macOS signature that survives updates (free)

Apple's Developer ID costs money, so Renderd does not use it. Instead:

- `install.sh` puts `Renderd.app` in Applications without the quarantine
  flag, so macOS opens it with no "unidentified developer" block.
- A free self-signed certificate keeps the app's identity the same from one
  release to the next, so Screen Recording and Accessibility stay allowed
  after an update. Make it once on a Mac:

  ```sh
  tools/bundle-desktop/make-signing-cert.sh
  ```

  and add the two secrets it prints (`MACOS_SELF_SIGNED_P12`,
  `MACOS_SELF_SIGNED_PASSWORD`). Without them the app is signed ad hoc, and
  macOS asks for the permissions again after each update.

People who download the `.dmg` from the browser still have to right-click,
Open the first time. The website points Mac users to `install.sh` instead.
