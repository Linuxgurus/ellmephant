# Authority: no borrowed sessions (#444)

Borrowed authority was removed in #444. A pen does not wear another pen's hat: authority is held by
the pen's place in the tree and by row ownership. The old `sudo`, `lend`, `pass`, `release` and
`sudo/...` verbs, their `sudoers` policies and `active_sudo` sessions, the `ELLMEPHANT_SUDOERS` seed,
and the `borrowed` read-audit reason are gone.

## What authority means now

- **Identity and ancestry.** A pen acts as itself, or credits one of its own descendants with
  `as: <pen>`; parentage is the grant. A peer or an ancestor is refused.
- **Owner.** `owner` names the pen answerable for a row. The owner, its ancestors, and the commons
  rules gate writes; a lost-owner row is writable by nobody until adopted.
- **Audience.** `public`, `pen:<name>` and `subtree:<name>` gate reads. A read that crosses a
  boundary is recorded in `private_read` with reason `subtree`, `search` or `forensic` — never
  `borrowed`.
- **Freeze.** `pen_freeze` / `pen_unfreeze` stops a pen writing while its rows still answer every
  reader they did before. It is a reversible write-block, not containment: the pen itself or an
  ancestor can unfreeze it. `whois` reports `frozen_at` and `frozen_by`.
- **Root.** `estate` is the structural root and takes no credential; there is no borrowed estate
  session and no runtime break-glass reader.

## What stays out of the doors

Standing changes by provisioning: `ellmephant pen attach|mint|rotate|tree` and the pen registry.
The retired `ellmephant pen grant|declare|lend|sudo|release|sessions|revoke|policies` commands are
gone with the tables they drove. Forward migration `0067_drop_borrowed_authority.sql` drops
`sudoers`, `active_sudo` and `pen_external_id`, deletes `borrowed` audit rows, and rebuilds
`private_read` without that reason.
