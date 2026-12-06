def fixture
  for x, y in a
    foo(x)
    bar(y)
  end
end

for x, y in a
  foo(x)
  bar(y)
end
