# Paycheck Budget for Android

The Paycheck Budget app (`../budget-app/index.html`) as a native Android app, with live bank
connections through Plaid and a budget that stays in sync between your phone and computer.

## How it fits together

```
 Phone (this app)                 Your PaycheckZero server               Plaid
 ┌───────────────────────┐        ┌──────────────────────────────┐      ┌──────────┐
 │ the app's own screens │  HTTPS │ /api/v1/budget/state         │      │          │
 │ (bundled page)        │───────▶│   one budget, versioned      │      │          │
 │                       │        │ /api/v1/budget/plaid/...     │─────▶│ /link    │
 │ Plaid Link SDK ◀──────┼─link───│   link token, exchange,      │      │ /item    │
 │  (bank sign-in)       │ token  │   sync, remove               │      │ /trans…  │
 │                       │        │ holds the Plaid secret and   │      │          │
 │ sign-in tokens in the │        │ bank access tokens (encrypted│      │          │
 │ Android Keystore      │        │ with the server's data key)  │      │          │
 └───────────────────────┘        └──────────────────────────────┘      └──────────┘
                                   also serves the same page at /budget
                                   for your computer
```

- **Screens, wording, behaviour:** unchanged. The app shows the same page as the web version,
  bundled into the APK at build time from `budget-app/index.html`, so there is one copy to edit.
  It works offline, with the budget saved on the phone as before.
- **The Plaid secret never reaches the phone.** The server creates link tokens, exchanges the
  public token and keeps the bank access token encrypted. The phone only sees a short-lived link
  token and the one-time public token.
- **Sync:** sign in under **Settings › Sync and bank connections** (or tap **I already use this on another phone or computer** on the welcome screen) with the email and password of your
  PaycheckZero server. The budget is saved there with a version number and pulled again each time
  you open the app. If two devices change it at once, the most recent change wins (as it did when
  the budget was saved in your Claude account). The first time a device with its own budget signs
  in, it asks which copy to keep.
- **On a computer:** sign in on the server's website, then open `https://<your server>/budget`.
  It's the same page and the same budget, and Plaid works there too.

## Connecting banks

1. **On the server**, add your Plaid keys under **Settings › Bank providers** (or set
   `PZ_PLAID_CLIENT_ID`, `PZ_PLAID_SECRET` and `PZ_PLAID_ENV`). See the main README.
2. **In the Plaid dashboard**, under *Team settings › API › Allowed Android package names*, add
   `io.github.larrydewey.paycheckbudget`. For the debug build, also add
   `io.github.larrydewey.paycheckbudget.debug`. Plaid needs this for banks that sign you in
   through their own app or website (OAuth), such as Capital One, Citi and Schwab.
3. **In the app**, open **Settings › Bring in your bank activity › Connect my bank**. After you sign
   in to the bank, choose where each of its accounts goes: one of your existing accounts, a new
   account, or "Don't bring it in". Also choose the date to bring transactions in from.

What a sync does (the same rules as CSV import):

- Skips anything already brought in.
- Puts each transaction on its line of that paycheck's sheet: a store you moved before goes where
  you put it last time; otherwise a match on the name ("NETFLIX.COM" → Netflix), the kind of store
  (Smith's → Groceries), or the same amount within a week of the due date. A deposit about the
  size of your paycheck becomes the paycheck. Everything else goes on **Not planned**, where you
  tap it to move it, and the app remembers.
- Turns a card payment seen from both checking and the card into **one transfer**, so it isn't
  counted twice.
- Leaves pending charges out until they post.
- Follows Plaid when it changes or removes a transaction.
- Shows the bank's balance under Actual on the Paycheck and Cards pages, with ✓ matches, or how
  far apart they are.
- Starts a new account at the bank's own balance.

Banks sync by themselves when you open the app, if their last sync was more than 4 hours ago, and
whenever you tap **Sync now**. If a bank needs you to sign in again, a **Sign in** button appears
next to it. Plaid covers most US banks and cards. If one of yours isn't offered, or keeps
disconnecting, keep using CSV import for it: the two can be mixed freely.

## Building

You need JDK 17 or newer and the Android SDK (platform 36). Android Studio provides both.

```bash
cd android
./gradlew assembleDebug        # app/build/outputs/apk/debug/app-debug.apk
adb install -r app/build/outputs/apk/debug/app-debug.apk
```

Or open the `android/` folder in Android Studio and press Run.

GitHub Actions (`.github/workflows/android.yml`) builds the debug APK on every change to
`android/` or `budget-app/`. Download it from the run's **Artifacts**.

### Release APK

Create a signing key once, and keep it safe: updates must be signed with the same key.

```bash
keytool -genkeypair -v -keystore release.jks -alias paycheck-budget -keyalg RSA -keysize 4096 -validity 10000
```

Then either put `storeFile`, `storePassword`, `keyAlias` and `keyPassword` in
`android/keystore.properties` (gitignored) and run `./gradlew assembleRelease`, or add these GitHub
secrets so a `v*` tag builds a signed APK:

- `PB_KEYSTORE_BASE64`: the output of `base64 -w0 release.jks`
- `PB_KEYSTORE_PASSWORD`
- `PB_KEY_ALIAS`
- `PB_KEY_PASSWORD`

## Notes

- **Server address:** use `https://` wherever the server is reachable from outside your home.
  Plain `http://192.168.x.x:8080` works on your home Wi-Fi only. The app allows it for that reason,
  and the sign-in form says so. For a self-signed HTTPS certificate, install it on the phone
  (*Settings › Security › Encryption & credentials › Install a certificate*).
- **Backups:** the app opts out of Android cloud backups, because the budget and sign-in tokens
  shouldn't sit in a backup. Your server is the backup: sign in, and the budget comes back on a
  new phone.
- **Android System WebView** must be reasonably current (version 86 or newer). Sync and Plaid need
  it, and the Play Store keeps it updated.
- An iPhone app can reuse the same page and server API. Only this thin native shell would need
  to be rewritten in Swift, using Plaid's iOS SDK.
