def same(items)
  items.map { |item| item.name.upcase + "!" }.select { |name| name.size > 3 }
end
