def m(a, b = 1, *c, d, e:, f: 2, **g, &h)
  a
end

def n((a, b), c = foo(3))
end

def o(*, **, &)
end

def p(...)
  q(...)
end

def r(**nil); end
