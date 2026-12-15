#!/usr/bin/env bash
# Builds the website into /target/site, and checks every link in it. Run by
# `./run site`, here and in CI alike. Nothing is written twice: the manuals,
# the changelog, the README's examples and the measured numbers are taken
# from where they are kept.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=/target/site
TMP=/tmp/site
SRC=$TMP/book/src
rm -rf $OUT $TMP /target/doc
mkdir -p $SRC/manual $SRC/json $TMP/book/theme/fonts

fill() { lua5.4 site/fill.lua "$1"; }
# The README between two lines, without them.
readme() { sed -n "/^$1\$/,/^$2\$/p" README.md | sed '1d;$d'; }

# The README's numbers must be those of site/data.
echo '@README_NUMBERS@' > $TMP/numbers.md
diff <(readme '<!-- numbers: .* -->' '<!-- end of numbers -->') <(fill $TMP/numbers.md) \
  || { echo "README.md: its numbers are not those of site/data; the lines marked > are" >&2; exit 1; }

# The sentences that say how many files of the official suite pass.
passed=$(sed -n 's/^suite: \([0-9]*\) passed.*/\1/p' tests/suite.expected)
for page in README.md site/trust.md; do
  grep -qE "\b$passed of (the|its) 32 files" $page || { echo "$page: $passed files of the suite pass" >&2; exit 1; }
done

# site/logo must hold the files that are used, and no others.
diff <(cd site && ls logo/* | sort) \
  <(grep -ohE 'logo/[a-z-]+\.(svg|png)' README.md site/*.html crates/*/src/lib.rs | sort -u) \
  || { echo "site/logo: its files are marked <, those used but not there >" >&2; exit 1; }
fill site/nav.html > $TMP/book/theme/header.hbs
cp site/head.html $TMP/book/theme/head.hbs

# The book. Its sources link each other as they lie in the repository.
cp crates/moonlet/manual/*.md $SRC/manual
cp crates/moonlet-json/manual/*.md $SRC/json
cp site/recipes.md site/compatibility.md site/trust.md $SRC
cp CHANGELOG.md $SRC/changelog.md
fill site/speed.md > $SRC/speed.md
sed -i -E -e 's~\]\((\.\./)?crates/moonlet/manual/~](manual/~g' -e 's~\]\((\.\./)?crates/moonlet-json/manual/~](json/~g' \
  -e 's~\]\(\.\./\.\./moonlet/manual/~](../manual/~g' -e 's~\]\(([^):#]*)README\.md~](\1index.html~g' $SRC/*.md $SRC/*/*.md
cp site/SUMMARY.md $SRC
cp site/book.toml site/style.css $TMP/book
cp site/logo/favicon.svg $TMP/book/theme
echo '/* The reader'"'"'s own fonts (style.css). */' > $TMP/book/theme/fonts/fonts.css
mdbook build $TMP/book -d $OUT

# The landing page, its code colored by rustdoc as in the API docs.
for part in head nav; do fill site/$part.html | sed 's/{{ path_to_root }}//g' > $TMP/$part.html; done
{ echo '# code'; awk '/^```(toml|rust)$/ { on = 1 } on { print } /^```$/ { on = 0 }' README.md; } > $TMP/code.md
rustdoc $TMP/code.md -o $TMP --markdown-no-toc
awk -v dir=$TMP '/<pre / { n++; on = 1; sub(/.*<pre /, "<pre ") }
  on { file = dir "/" (n == 1 ? "dependency" : "example-" n - 1) ".html"; line = $0; sub(/<\/pre>.*/, "</pre>", line); print line > file }
  /<\/pre>/ { on = 0 }' $TMP/code.html
readme '## Authorship' '## Licence' | sed '/^$/d' > $TMP/authorship.txt
fill site/landing.html > $OUT/index.html
cp -r site/style.css site/logo $OUT

RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p moonlet -p moonlet-json --locked -q
cp -r /target/doc $OUT/api
# rustdoc makes no page for /api/ itself, though its help page links there.
echo '<!DOCTYPE html><html lang="en"><title>moonlet: API</title><meta http-equiv="refresh" content="0; url=moonlet/index.html"><a href="moonlet/index.html">moonlet: API</a></html>' > $OUT/api/index.html

lua5.4 site/links.lua $OUT . https://emblaze182.github.io/moonlet https://github.com/emblaze182/moonlet
