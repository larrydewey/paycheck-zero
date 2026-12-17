# Paycheck Budget — handoff for Claude Code

`index.html` is the complete working app: one self-contained page (HTML + CSS + JavaScript, no build step, no libraries). Open it in a browser to run it. It was built as a Claude artifact; in that setting it saves to the user's Claude account (`claude.use("db")`), and anywhere else it falls back to the browser's `localStorage`.

## What I want next
1. **A real iPhone and Android app** from this. Keep the screens, wording and behavior the same.
2. **Live bank connections through Plaid** (to replace the CSV import). This needs a small backend server that holds the Plaid client ID and secret, creates link tokens, exchanges public tokens, and syncs transactions. The app must never contain the Plaid secret.
3. **Data that syncs between my phone and computer** (once it's no longer stored in my Claude account).

My banks and cards: Mountain America Credit Union (MACU), Ally, American Express, Citi, Navy Federal, Charles Schwab, Capital One.

## How the app works (keep this behavior)
- **Pay schedules:** weekly, every 2 weeks, twice a month (15th & last day), monthly.
- **Paycheck tab:** like a paper ledger. *Income* (paycheck + carried over + extra income like gifts or refunds) gives the **Start** total. Then *Bills* are subtracted line by line with a running "left" after each one. Lines can be dragged to reorder, and names/amounts are edited inline. Views: line by line, or grouped by collapsible category. Search box.
- **Checking off a bill** creates a transaction marked **"waiting to clear"** (pending). Each account shows *what you can spend* (all transactions) and *Bank shows* (cleared only). Tap **Cleared** when it posts.
- **Accounts tab:** a bank-statement style register per account (cleared items with running balance, a pending section, a balance chart, and a "Check against my bank" reconcile box). Transfers between accounts are one transaction that appears in both registers.
- **Credit cards:** charge-by-charge list; payments pay off the oldest charges first, so the balance counts down to zero.
- **Savings funds** (Christmas, vacation, emergency…): goal + amount per paycheck. A line is added to each new paycheck until the fund is full. "Use money" logs what it was for.
- **Plan tab:** reference list of everything paid monthly, grouped by heading, with a 50/30/20 needs/wants/savings check. Informational only; it never changes the paycheck.
- **Spending tab:** purchases by category → subcategory, compared with what's planned, plus a 6-month trend.
- **CSV import:** detects each bank's format (Amex charges positive; Citi signed Credit column; Capital One Debit/Credit; Schwab title/total rows; Navy Federal Credit/Debit indicator; Ally signed amounts). It skips pending rows and duplicates. It matches already-entered bills by amount within 7 days, even when the bank's wording differs, and marks them cleared. Amazon order-history import adds item-level detail.
- **Amounts** are typed with live money formatting ($110,000.00), and negatives show in parentheses.
- **Start over:** press and hold for 1.5 seconds, then choose "redo this paycheck" or "fresh start from today's balances".

## Data model (all in one state object `S`)
- `accounts[]`: `{id, name, type: checking|savings|fund|retirement|credit, open, goal, per, bank}`. Credit balances are negative when money is owed.
- `tx[]`: every money movement, as `{id, date, from, to, amt, note, src, cat, sub, pend, bankKey, bankNote}`. `from`/`to` are account ids, or `''` for outside. A balance is the opening balance plus everything in, minus everything out.
- `pc`: the current paycheck, `{id, date, amount, carry, acct, deposited, inc[], lines[]}`.
- `bills[]`: repeating bills that fill each new paycheck (`repeat` + `due`, or `freq` every/first/last).
- `plan[]`, `cats[]` (with `subs`), `banks[]`, `hist[]` (finished paychecks with balance snapshots).
