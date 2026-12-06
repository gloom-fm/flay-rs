def m
  a
rescue Foo => e
  b
  c
else
  d
ensure
  e
end

def n
  a
  b
ensure
  c
end
