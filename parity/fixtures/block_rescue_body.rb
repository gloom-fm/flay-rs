def fixture
  a.each do |x|
    foo
  rescue
    bar
  end
end

a.each do |x|
  foo
rescue
  bar
end
