def fixture
  a.each do |x|
    foo(x)
    bar(x)
  end
end

a.each do |x|
  foo(x)
  bar(x)
end
