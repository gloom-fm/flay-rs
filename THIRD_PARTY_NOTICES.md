# Third-party notices

`flay_rs` ports code from the projects below. Their copyright notices and
licenses apply to the parts ported from them.

## Flay 2.14.5

Structural hashing, mass, pruning, the identical check, reports and the `flay_erb` plugin (`crates/flay-core`, `ext/flay_rs`).

Copyright (c) Ryan Davis, Seattle.rb

License: MIT (text below).

## sexp_processor 4.17.6

`Sexp#mass`, `Sexp#==`, `Sexp::Matcher` (`crates/flay-core/src/sexp.rs`, `matcher/`).

Copyright (c) Ryan Davis, seattle.rb

License: MIT (text below).

## ruby2ruby 2.6.2

`crates/flay-core/src/ruby2ruby.rs`.

Copyright (c) Ryan Davis, seattle.rb

License: MIT (text below).

## Erubi 1.13.1

The ERB engine Flay's `flay_erb` plugin uses (`crates/flay-core/src/erb.rs`).

copyright(c) 2006-2011 kuwata-lab.com all rights reserved.
copyright(c) 2016-2021 Jeremy Evans

License: MIT (text below).

## Prism 2.1.0

`Prism::Translation::RubyParser` (`translation.rs`/`translate.rs`, `attach_comments.rs`).

Copyright 2022-present, Ruby developers

License: MIT (text below).

## Ruby

`Enumerable#sort_by`'s introsort (`rb_uniform_intro_sort_2` in `enum.c`), in `ruby_sort.rs`.

Copyright (C) 1993-2013 Yukihiro Matsumoto. All rights reserved.

License: BSD-2-Clause (text below).

## License texts

### BSD-2-Clause

```
Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions
are met:
1. Redistributions of source code must retain the above copyright
   notice, this list of conditions and the following disclaimer.
2. Redistributions in binary form must reproduce the above copyright
   notice, this list of conditions and the following disclaimer in the
   documentation and/or other materials provided with the distribution.

THIS SOFTWARE IS PROVIDED BY THE AUTHOR AND CONTRIBUTORS ``AS IS'' AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
ARE DISCLAIMED.  IN NO EVENT SHALL THE AUTHOR OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
SUCH DAMAGE.
```

### MIT

```
Permission is hereby granted, free of charge, to any person obtaining
a copy of this software and associated documentation files (the
"Software"), to deal in the Software without restriction, including
without limitation the rights to use, copy, modify, merge, publish,
distribute, sublicense, and/or sell copies of the Software, and to
permit persons to whom the Software is furnished to do so, subject to
the following conditions:

The above copyright notice and this permission notice shall be
included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE
LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION
WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
```
