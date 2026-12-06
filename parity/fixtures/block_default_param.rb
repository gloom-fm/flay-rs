def fixture
  a.each { |x = 1, y: 2| x }
end

a.each { |x = 1, y: 2| x }
